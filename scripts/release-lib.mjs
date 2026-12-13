import { createHash, createPublicKey, verify as cryptoVerify } from "node:crypto";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

export const DEFAULT_GITHUB_REPO = "yk-liang/agent-session-manager";
export const UNIVERSAL_PLATFORMS = ["darwin-aarch64", "darwin-x86_64"];
export const METADATA_FILE = "BUILD_METADATA.json";

const SEMVER_STABLE_RE = /^\d+\.\d+\.\d+$/;
const SHA256_HEX_RE = /^[0-9a-f]{64}$/i;
const GIT_COMMIT_RE = /^[0-9a-f]{40}$/i;
const STRICT_BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/;
const RFC3339_RE = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})(?:\.\d{1,9})?(?:Z|([+-])(\d{2}):(\d{2}))$/;
const MANIFEST_TOP_LEVEL_KEYS = ["notes", "platforms", "pub_date", "version"];
const PLATFORM_ENTRY_KEYS = ["signature", "url"];
// ASN.1 SPKI DER prefix for raw 32-byte Ed25519 public key (RFC 8410).
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

/**
 * 严格按 RFC 4648 标准解码 Base64，与 Rust `base64::engine::general_purpose::STANDARD`
 * 同口径：拒绝任何空白、换行、非法字符或非规范填充。
 */
export function decodeStrictBase64(value, label = "Base64 value") {
  if (typeof value !== "string" || value.length === 0) {
    throw new Error(`${label} must be a non-empty strict Base64 string`);
  }
  if (value.length % 4 !== 0 || !STRICT_BASE64_RE.test(value)) {
    throw new Error(`${label} is not valid strict Base64 (whitespace or invalid characters detected)`);
  }
  const decoded = Buffer.from(value, "base64");
  if (decoded.toString("base64") !== value) {
    throw new Error(`${label} has non-canonical Base64 encoding`);
  }
  return decoded;
}

/** 严格校验 RFC 3339 时间戳（与 Rust `time::format_description::well_known::Rfc3339` 对齐，拒绝纯日期或非法日历日期）。 */
export function isValidRfc3339Timestamp(value) {
  if (typeof value !== "string") return false;
  const match = value.match(RFC3339_RE);
  if (!match) return false;
  const year = Number.parseInt(match[1], 10);
  const month = Number.parseInt(match[2], 10);
  const day = Number.parseInt(match[3], 10);
  const hour = Number.parseInt(match[4], 10);
  const minute = Number.parseInt(match[5], 10);
  const second = Number.parseInt(match[6], 10);
  if (month < 1 || month > 12) return false;
  const maxDay = new Date(Date.UTC(year, month, 0)).getUTCDate();
  if (day < 1 || day > maxDay) return false;
  if (hour > 23 || minute > 59 || second > 59) return false;
  if (match[7]) {
    const offHour = Number.parseInt(match[8], 10);
    const offMin = Number.parseInt(match[9], 10);
    if (offHour > 23 || offMin > 59) return false;
  }
  return !Number.isNaN(Date.parse(value));
}

/**
 * 保护输出目录边界：严禁指向仓库根目录、文件系统根目录或任意已有非空目录，
 * 避免 `--output-dir` 误删仓库文件或覆盖先前已验收产物。
 */
export function assertSafeFreshOutputDir(outDir, repoRoot) {
  const resolvedOut = path.resolve(outDir);
  const resolvedRoot = path.resolve(repoRoot);
  if (resolvedOut === resolvedRoot || resolvedOut === path.parse(resolvedOut).root) {
    throw new Error(`Refusing unsafe output directory: ${resolvedOut}`);
  }
  if (existsSync(path.join(resolvedOut, ".git"))) {
    throw new Error(`Refusing output directory inside a git root: ${resolvedOut}`);
  }
  if (existsSync(resolvedOut)) {
    if (!statSync(resolvedOut).isDirectory()) {
      throw new Error(`Output path exists and is not a directory: ${resolvedOut}`);
    }
    if (readdirSync(resolvedOut).length > 0) {
      throw new Error(
        `Output directory already exists and is not empty: ${resolvedOut}. Choose a fresh --output-dir or explicitly archive/remove the previous directory first.`,
      );
    }
  }
  return resolvedOut;
}

/**
 * 从 Cargo.toml 的 `[package]` 段解析版本号，避免误匹配依赖项中的 `version = "..."`。
 */
export function parseCargoVersion(cargoToml) {
  let inPackage = false;
  for (const rawLine of cargoToml.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    if (line.startsWith("[")) {
      inPackage = line === "[package]";
      continue;
    }
    if (inPackage) {
      const match = line.match(/^version\s*=\s*"([^"]+)"/);
      if (match) return match[1].trim();
    }
  }
  throw new Error("Unable to find [package].version in src-tauri/Cargo.toml");
}

/** 校验各版本文件完全一致且为正式 SemVer（不含预发布后缀）。 */
export function validateVersions({ packageJsonVersion, cargoVersion, coreCargoVersion, tauriVersion }) {
  const values = {
    "package.json": String(packageJsonVersion ?? "").trim(),
    "src-tauri/Cargo.toml": String(cargoVersion ?? "").trim(),
    ...(coreCargoVersion !== undefined ? { "src-tauri/core/Cargo.toml": String(coreCargoVersion ?? "").trim() } : {}),
    "src-tauri/tauri.conf.json": String(tauriVersion ?? "").trim(),
  };
  const unique = new Set(Object.values(values));
  if (unique.size !== 1) {
    const details = Object.entries(values).map(([file, ver]) => `${file}=${ver}`).join(", ");
    throw new Error(`Version mismatch across manifests: ${details}`);
  }
  const version = values["package.json"];
  if (!SEMVER_STABLE_RE.test(version)) {
    throw new Error(`Release version must be a stable SemVer (X.Y.Z), got "${version}"`);
  }
  return version;
}

export function expectedReleaseAssetUrl(version, archiveFileName, repo = DEFAULT_GITHUB_REPO) {
  return `https://github.com/${repo}/releases/download/v${version}/${archiveFileName}`;
}

export function parseReleaseArgs(argv) {
  let notesPath = null;
  let publish = false;
  let publishExisting = false;
  let allowDirty = false;
  let skipDmg = false;
  let outputDir = null;
  let reviewSha256 = null;

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "--notes") {
      notesPath = argv[++i] ?? null;
    } else if (arg.startsWith("--notes=")) {
      notesPath = arg.slice("--notes=".length);
    } else if (arg === "--publish") {
      publish = true;
    } else if (arg === "--publish-existing") {
      publishExisting = true;
    } else if (arg === "--allow-dirty") {
      allowDirty = true;
    } else if (arg === "--skip-dmg") {
      skipDmg = true;
    } else if (arg === "--output-dir") {
      outputDir = argv[++i] ?? null;
    } else if (arg.startsWith("--output-dir=")) {
      outputDir = arg.slice("--output-dir=".length);
    } else if (arg === "--review-sha256") {
      reviewSha256 = argv[++i] ?? null;
    } else if (arg.startsWith("--review-sha256=")) {
      reviewSha256 = arg.slice("--review-sha256=".length);
    } else if (arg === "--help" || arg === "-h") {
      return { help: true };
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  if (!notesPath || !notesPath.trim()) {
    throw new Error("Missing required argument: --notes <markdown-file>");
  }
  if (publish && publishExisting) {
    throw new Error("--publish and --publish-existing are mutually exclusive");
  }
  if ((publish || publishExisting) && allowDirty) {
    throw new Error("Publishing cannot be combined with --allow-dirty");
  }
  if ((publish || publishExisting) && skipDmg) {
    throw new Error("Publishing cannot be combined with --skip-dmg");
  }
  if (publishExisting) {
    if (!reviewSha256 || !SHA256_HEX_RE.test(reviewSha256.trim())) {
      throw new Error(
        "--publish-existing requires --review-sha256 <64-hex-sha256-of-BUILD_METADATA.json> recorded during release review",
      );
    }
  } else if (reviewSha256 !== null) {
    throw new Error("--review-sha256 can only be used with --publish-existing");
  }

  return {
    help: false,
    notesPath: notesPath.trim(),
    publish,
    publishExisting,
    allowDirty,
    skipDmg,
    outputDir,
    reviewSha256: reviewSha256 ? reviewSha256.trim().toLowerCase() : null,
  };
}

/** 构造同时映射 Apple Silicon 与 Intel 到同一 Universal 更新包的 `latest.json`。 */
export function buildLatestManifest({
  version,
  notes,
  pubDate,
  archiveFileName,
  signature,
  repo = DEFAULT_GITHUB_REPO,
  baseUrl,
}) {
  const cleanNotes = String(notes ?? "").trim();
  if (!cleanNotes) throw new Error("Release notes content cannot be empty");
  if (!isValidRfc3339Timestamp(pubDate)) {
    throw new Error(`Manifest pub_date must be a valid RFC 3339 timestamp, got: ${pubDate}`);
  }
  if (typeof signature !== "string" || !signature.length) {
    throw new Error("Update archive signature cannot be empty");
  }
  decodeMinisignSignature(signature);
  const url = baseUrl
    ? `${baseUrl.replace(/\/+$/, "")}/${archiveFileName}`
    : expectedReleaseAssetUrl(version, archiveFileName, repo);
  const entry = { signature, url };
  return {
    version,
    notes: cleanNotes,
    pub_date: pubDate,
    platforms: Object.fromEntries(UNIVERSAL_PLATFORMS.map(platform => [platform, { ...entry }])),
  };
}

export function decodeMinisignPubkey(pubkeyBase64) {
  const text = decodeStrictBase64(pubkeyBase64, "Minisign public key").toString("utf8");
  const lines = text.replace(/\r\n/g, "\n").replace(/\n$/, "").split("\n");
  if (lines.length !== 2 || !lines[0].startsWith("untrusted comment:")) {
    throw new Error("Invalid minisign public key format");
  }
  const raw = decodeStrictBase64(lines[1], "Minisign public key payload");
  if (raw.length !== 42) {
    throw new Error(`Invalid minisign public key length: expected 42 bytes, got ${raw.length}`);
  }
  const alg = raw.subarray(0, 2).toString("ascii");
  if (alg !== "Ed") {
    throw new Error(`Unsupported minisign public key algorithm: ${alg}`);
  }
  const keyId = raw.subarray(2, 10);
  const rawPubkey = raw.subarray(10, 42);
  const keyObject = createPublicKey({
    key: Buffer.concat([ED25519_SPKI_PREFIX, rawPubkey]),
    format: "der",
    type: "spki",
  });
  return { keyId, keyObject };
}

export function decodeMinisignSignature(signatureBase64) {
  const text = decodeStrictBase64(signatureBase64, "Minisign signature").toString("utf8");
  const lines = text.replace(/\r\n/g, "\n").replace(/\n$/, "").split("\n");
  if (lines.length !== 4 || !lines[0].startsWith("untrusted comment:") || !lines[2].startsWith("trusted comment:")) {
    throw new Error("Invalid minisign signature format");
  }
  const sigBlock = decodeStrictBase64(lines[1], "Minisign signature block");
  if (sigBlock.length !== 74) {
    throw new Error(`Invalid minisign signature block length: expected 74 bytes, got ${sigBlock.length}`);
  }
  const alg = sigBlock.subarray(0, 2).toString("ascii");
  if (alg !== "ED" && alg !== "Ed") {
    throw new Error(`Unsupported minisign signature algorithm: ${alg}`);
  }
  const keyId = sigBlock.subarray(2, 10);
  const signature = sigBlock.subarray(10, 74);
  const trustedComment = lines[2].slice("trusted comment:".length).trimStart();
  const globalSignature = decodeStrictBase64(lines[3], "Minisign global signature");
  if (globalSignature.length !== 64) {
    throw new Error(`Invalid minisign global signature length: expected 64 bytes, got ${globalSignature.length}`);
  }
  return { prehashed: alg === "ED", keyId, signature, trustedComment, globalSignature };
}

function extractSignedVersion(trustedComment) {
  for (const field of trustedComment.split("\t")) {
    if (field.startsWith("version:")) {
      return field.slice("version:".length);
    }
  }
  return null;
}

/**
 * 与客户端 `minisign-verify` / `tauri-plugin-updater` 同口径执行真实 Ed25519 密码学验签：
 * 1. 严格 Base64 解码并核对密钥 ID 与算法；
 * 2. 校验归档内容（ED 预哈希 Blake2b-512 或 Ed 原始载荷）的 Ed25519 签名；
 * 3. 校验受信注释的全局 Ed25519 签名；
 * 4. 校验受信注释中的 `version:`（严格匹配客户端仅剥离小写 `v` 前缀的规则）与预期版本号一致。
 */
export function verifyMinisignSignature(
  archiveBytes,
  signatureBase64,
  pubkeyBase64,
  expectedVersion,
  { requireSignedVersion = true } = {},
) {
  const pub = decodeMinisignPubkey(pubkeyBase64);
  const sig = decodeMinisignSignature(signatureBase64);

  if (!pub.keyId.equals(sig.keyId)) {
    throw new Error(
      `Signing key mismatch: signature key ID (${sig.keyId.toString("hex")}) does not match configured public key (${pub.keyId.toString("hex")})`,
    );
  }

  const payload = sig.prehashed
    ? createHash("blake2b512").update(archiveBytes).digest()
    : archiveBytes;
  const payloadValid = cryptoVerify(null, payload, pub.keyObject, sig.signature);
  if (!payloadValid) {
    throw new Error("Archive Ed25519 signature verification failed (archive may be corrupted or signed with a different key)");
  }

  const globalInput = Buffer.concat([sig.signature, Buffer.from(sig.trustedComment, "utf8")]);
  const globalValid = cryptoVerify(null, globalInput, pub.keyObject, sig.globalSignature);
  if (!globalValid) {
    throw new Error("Trusted comment global Ed25519 signature verification failed");
  }

  const signedVersion = extractSignedVersion(sig.trustedComment);
  if (!signedVersion) {
    if (requireSignedVersion) {
      throw new Error("Signature trusted comment is missing required signed version (`version:<ver>`)");
    }
    return { signedVersion: null };
  }
  // 与 tauri-plugin-updater `strip_prefix('v')` 同口径：仅允许小写 `v` 前缀，拒绝 `V0.1.42` 或前后空白。
  const normalizedSigned = signedVersion.startsWith("v") ? signedVersion.slice(1) : signedVersion;
  const expectedStr = String(expectedVersion);
  const normalizedExpected = expectedStr.startsWith("v") ? expectedStr.slice(1) : expectedStr;
  if (normalizedSigned !== normalizedExpected) {
    throw new Error(`Signed version (${signedVersion}) does not match release version (${expectedVersion})`);
  }
  return { signedVersion };
}

function assertExactKeys(obj, expectedKeys, label) {
  const actual = Object.keys(obj).sort();
  const expected = [...expectedKeys].sort();
  if (actual.length !== expected.length || actual.some((key, index) => key !== expected[index])) {
    throw new Error(`${label} must contain exact keys [${expected.join(", ")}], got [${actual.join(", ")}]`);
  }
}

/**
 * 自检 `latest.json` 结构（禁止 `name` 别名或多余字段）、严格 RFC 3339 `pub_date`、
 * 精确平台键集合（禁止 `{os}-{arch}-{installer}` 遮蔽键）、精确资产 URL，
 * 并在提供归档与公钥时执行真实 Ed25519 密码学验签。
 */
export function validateLatestManifest(
  manifest,
  expectedVersion,
  {
    expectedArchiveUrl = null,
    expectedRepo = DEFAULT_GITHUB_REPO,
    allowHttpLoopback = false,
    archiveBytes = null,
    pubkey = null,
    requireSignedVersion = true,
  } = {},
) {
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    throw new Error("Manifest must be a JSON object");
  }
  assertExactKeys(manifest, MANIFEST_TOP_LEVEL_KEYS, "Manifest");
  if (manifest.version !== expectedVersion) {
    throw new Error(`Manifest version mismatch: expected ${expectedVersion}, got ${manifest.version}`);
  }
  if (typeof manifest.notes !== "string" || !manifest.notes.trim()) {
    throw new Error("Manifest notes must be a non-empty string");
  }
  if (!isValidRfc3339Timestamp(manifest.pub_date)) {
    throw new Error(`Manifest pub_date must be a valid RFC 3339 timestamp: ${manifest.pub_date}`);
  }
  const platforms = manifest.platforms;
  if (!platforms || typeof platforms !== "object" || Array.isArray(platforms)) {
    throw new Error("Manifest platforms object is missing");
  }
  assertExactKeys(platforms, UNIVERSAL_PLATFORMS, "Manifest platforms");

  const seen = new Set();
  for (const key of UNIVERSAL_PLATFORMS) {
    const entry = platforms[key];
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      throw new Error(`Manifest platform ${key} must be an object`);
    }
    assertExactKeys(entry, PLATFORM_ENTRY_KEYS, `Manifest platform ${key}`);
    if (typeof entry.signature !== "string" || !entry.signature.length) {
      throw new Error(`Manifest platform ${key} has empty signature`);
    }
    decodeMinisignSignature(entry.signature);
    if (archiveBytes && pubkey) {
      verifyMinisignSignature(archiveBytes, entry.signature, pubkey, expectedVersion, {
        requireSignedVersion,
      });
    }
    if (typeof entry.url !== "string" || !entry.url.length) {
      throw new Error(`Manifest platform ${key} URL is missing`);
    }
    let parsedUrl;
    try {
      parsedUrl = new URL(entry.url);
    } catch {
      throw new Error(`Manifest platform ${key} URL is invalid: ${entry.url}`);
    }
    if (parsedUrl.username || parsedUrl.password) {
      throw new Error(`Manifest platform ${key} URL must not contain credentials: ${entry.url}`);
    }
    if (expectedArchiveUrl !== null && entry.url !== expectedArchiveUrl) {
      throw new Error(
        `Manifest platform ${key} URL mismatch: expected ${expectedArchiveUrl}, got ${entry.url}`,
      );
    }
    if (allowHttpLoopback) {
      const isLoopback = ["http:", "https:"].includes(parsedUrl.protocol)
        && ["127.0.0.1", "localhost", "[::1]"].includes(parsedUrl.hostname);
      if (!isLoopback) {
        throw new Error(`Loopback manifest platform ${key} URL must target loopback host: ${entry.url}`);
      }
    } else {
      const expectedPrefix = `/${expectedRepo}/releases/download/v${expectedVersion}/`;
      if (
        parsedUrl.protocol !== "https:"
        || parsedUrl.origin !== "https://github.com"
        || !parsedUrl.pathname.startsWith(expectedPrefix)
        || parsedUrl.search
        || parsedUrl.hash
      ) {
        throw new Error(
          `Manifest platform ${key} URL must point to https://github.com${expectedPrefix}<asset>: ${entry.url}`,
        );
      }
    }
    if (!parsedUrl.pathname.endsWith(".app.tar.gz")) {
      throw new Error(`Manifest platform ${key} URL must target a .app.tar.gz archive: ${entry.url}`);
    }
    seen.add(`${entry.url}|${entry.signature}`);
  }
  if (seen.size !== 1) {
    throw new Error("Universal manifest entries darwin-aarch64 and darwin-x86_64 must point to the same archive and signature");
  }
}

/**
 * 严格校验 `BUILD_METADATA.json`：把构建提交、显式来源标志、公钥、更新说明摘要与 `SHA256SUMS.txt` 摘要绑定在同一份验收记录内。
 */
export function validateStagedReleaseMetadata(
  metadata,
  { expectedVersion, expectedPubkey, expectedNotesSha256 },
) {
  if (!metadata || typeof metadata !== "object" || Array.isArray(metadata)) {
    throw new Error("BUILD_METADATA.json must be a JSON object");
  }
  if (metadata.version !== expectedVersion) {
    throw new Error(`Staged metadata version (${metadata.version}) does not match workspace version (${expectedVersion})`);
  }
  if (typeof metadata.commit !== "string" || !GIT_COMMIT_RE.test(metadata.commit)) {
    throw new Error(`Staged metadata commit SHA is missing or malformed: ${metadata.commit}`);
  }
  if (metadata.allowDirty !== false) {
    throw new Error("Staged metadata must explicitly record allowDirty=false before publishing");
  }
  if (metadata.skipDmg !== false) {
    throw new Error("Staged metadata must explicitly record skipDmg=false before publishing");
  }
  if (metadata.pubkey !== expectedPubkey) {
    throw new Error("Staged metadata pubkey does not match tauri.conf.json plugins.updater.pubkey");
  }
  if (metadata.notesSha256 !== expectedNotesSha256) {
    throw new Error("Release notes file digest does not match staged BUILD_METADATA.json");
  }
  if (typeof metadata.checksumsSha256 !== "string" || !SHA256_HEX_RE.test(metadata.checksumsSha256)) {
    throw new Error("Staged metadata is missing valid checksumsSha256 binding to SHA256SUMS.txt");
  }
  return {
    commit: metadata.commit,
    checksumsSha256: metadata.checksumsSha256.toLowerCase(),
  };
}

/**
 * 发布前对本地 `release/v<version>/` 目录执行统一防篡改核验：
 * 1. 先核对 `BUILD_METADATA.json` 本身的 SHA-256 与人工验收记录 `--review-sha256` 完全一致（同时锁死 commit、来源标志与资产摘要）；
 * 2. 再核对 `SHA256SUMS.txt` 摘要与元数据一致，且 4 个必需正式资产齐全并逐一符合哈希；
 * 3. 最后核对 `latest.json`、独立 `.sig`、精确 GitHub 下载地址与真实 Ed25519 签名及版本绑定。
 */
export function verifyStagedReleaseDirectory({
  outDir,
  version,
  notes,
  expectedPubkey,
  expectedReviewSha256,
  repo = DEFAULT_GITHUB_REPO,
}) {
  const metaPath = path.join(outDir, METADATA_FILE);
  const checksumsPath = path.join(outDir, "SHA256SUMS.txt");
  const manifestPath = path.join(outDir, "latest.json");
  if (!existsSync(metaPath) || !existsSync(checksumsPath) || !existsSync(manifestPath)) {
    throw new Error(`Staged release directory ${outDir} is missing ${METADATA_FILE}, SHA256SUMS.txt, or latest.json. Run release:prepare first.`);
  }

  const metaBytes = readFileSync(metaPath);
  const actualReviewSha256 = sha256Buffer(metaBytes);
  if (actualReviewSha256 !== expectedReviewSha256) {
    throw new Error(
      `${METADATA_FILE} review digest mismatch: expected reviewed ${expectedReviewSha256}, got ${actualReviewSha256}`,
    );
  }
  const metadata = JSON.parse(metaBytes.toString("utf8"));
  const { commit: buildCommit, checksumsSha256 } = validateStagedReleaseMetadata(metadata, {
    expectedVersion: version,
    expectedPubkey,
    expectedNotesSha256: sha256Buffer(Buffer.from(notes.trim(), "utf8")),
  });

  const checksumsBytes = readFileSync(checksumsPath);
  const actualChecksumsSha256 = sha256Buffer(checksumsBytes);
  if (actualChecksumsSha256 !== checksumsSha256) {
    throw new Error(
      `SHA256SUMS.txt digest mismatch: expected ${checksumsSha256} from reviewed ${METADATA_FILE}, got ${actualChecksumsSha256}`,
    );
  }

  const checksumEntries = parseSha256Sums(checksumsBytes.toString("utf8"));
  const dmgName = `Agent-Session-Manager_${version}_universal.dmg`;
  const archiveName = `Agent-Session-Manager_${version}_universal.app.tar.gz`;
  const sigName = `${archiveName}.sig`;
  const requiredFiles = [dmgName, archiveName, sigName, "latest.json"];
  const stagedNames = new Set(checksumEntries.map(entry => entry.fileName));
  for (const required of requiredFiles) {
    if (!stagedNames.has(required)) {
      throw new Error(`Staged SHA256SUMS.txt is missing required release asset: ${required}`);
    }
  }
  if (stagedNames.size !== requiredFiles.length || checksumEntries.length !== requiredFiles.length) {
    throw new Error(
      `Staged SHA256SUMS.txt entries (${checksumEntries.map(e => e.fileName).join(", ")}) do not match expected release assets`,
    );
  }

  for (const { hash, fileName } of checksumEntries) {
    const filePath = path.join(outDir, fileName);
    if (!existsSync(filePath)) throw new Error(`Missing staged release artifact: ${filePath}`);
    const actual = sha256Buffer(readFileSync(filePath));
    if (actual !== hash) {
      throw new Error(`SHA-256 mismatch for ${fileName}: expected ${hash}, got ${actual}`);
    }
  }

  const manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  if (manifest.notes.trim() !== notes.trim()) {
    throw new Error("Release notes file does not match staged latest.json notes");
  }
  const archivePath = path.join(outDir, archiveName);
  const sigContent = readFileSync(path.join(outDir, sigName), "utf8").trim();
  if (manifest.platforms?.["darwin-aarch64"]?.signature !== sigContent) {
    throw new Error(`Staged ${sigName} does not match signature embedded in latest.json`);
  }
  validateLatestManifest(manifest, version, {
    expectedArchiveUrl: expectedReleaseAssetUrl(version, archiveName, repo),
    expectedRepo: repo,
    archiveBytes: readFileSync(archivePath),
    pubkey: expectedPubkey,
    requireSignedVersion: true,
  });

  return {
    buildCommit,
    checksumEntries,
    uploadPaths: [...checksumEntries.map(entry => entry.fileName), "SHA256SUMS.txt"]
      .map(name => path.join(outDir, name)),
  };
}

export function sha256Buffer(buffer) {
  return createHash("sha256").update(buffer).digest("hex");
}

export function formatSha256Sums(entries) {
  return entries.map(({ hash, fileName }) => `${hash}  ${fileName}\n`).join("");
}

export function parseSha256Sums(text) {
  const entries = [];
  for (const rawLine of String(text ?? "").split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const match = line.match(/^([0-9a-f]{64})\s{2}(.+)$/i);
    if (!match) throw new Error(`Malformed SHA256SUMS line: ${line}`);
    entries.push({ hash: match[1].toLowerCase(), fileName: match[2] });
  }
  return entries;
}

/**
 * 解析 `git ls-remote --tags <remote> refs/tags/<tag> refs/tags/<tag>^{}` 输出，
 * 兼容附注标签（优先取 `^{}` 解引用后的真实 commit SHA）与轻量标签。
 */
export function resolveRemoteTagCommit(lsRemoteOutput, tag) {
  const peeledRef = `refs/tags/${tag}^{}`;
  const directRef = `refs/tags/${tag}`;
  let directCommit = null;
  for (const rawLine of String(lsRemoteOutput ?? "").split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line) continue;
    const [sha, ref] = line.split(/\s+/);
    if (!sha || !ref) continue;
    if (ref === peeledRef) return sha;
    if (ref === directRef) directCommit = sha;
  }
  return directCommit;
}
