import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  assertSafeFreshOutputDir,
  buildLatestManifest,
  decodeMinisignPubkey,
  DEFAULT_GITHUB_REPO,
  expectedReleaseAssetUrl,
  formatSha256Sums,
  METADATA_FILE,
  parseCargoVersion,
  parseReleaseArgs,
  resolveRemoteTagCommit,
  sha256Buffer,
  validateLatestManifest,
  validateVersions,
  verifyStagedReleaseDirectory,
} from "./release-lib.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
// 固定独立构建目录，并在每次打包前清空 bundle 子目录，避免继承外部 CARGO_TARGET_DIR 或误拾旧产物。
const RELEASE_TARGET_DIR = path.join(root, "src-tauri/target-release");

function printHelp() {
  console.log(`Usage:
  # 第一步：在独立构建目录完成 Universal 构建、真密码学验签并落盘到全新目录 release/v<version>/
  TAURI_SIGNING_PRIVATE_KEY_PATH=~/.tauri/agent-session-manager.key \\
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD='<password>' \\
  npm run release:prepare -- --notes <markdown-file> [--allow-dirty] [--skip-dmg] [--output-dir <fresh-dir>]

  # 第二步：人工验收并推送 tag v<version> 后，按验收记录摘要直接上传同一套产物（绝不重建）
  npm run release:publish -- --notes <markdown-file> --review-sha256 <64-hex-digest>

  # 或一次性构建、校验并直接发布（要求本地与 GitHub 远端 tag 已指向当前 HEAD）
  TAURI_SIGNING_PRIVATE_KEY_PATH=~/.tauri/agent-session-manager.key \\
  TAURI_SIGNING_PRIVATE_KEY_PASSWORD='<password>' \\
  npm run release:prepare -- --notes <markdown-file> --publish

Options:
  --notes <file>           必填，更新说明 Markdown 文件（同时写入 latest.json 与 GitHub Release）
  --review-sha256 <hex>    --publish-existing 时必填，核验 BUILD_METADATA.json（绑定 commit、来源标志与全部资产摘要）
  --publish-existing       不重建，复核已验收目录的统一验收摘要、文件哈希、真验签与远端 tag 后上传发布
  --publish                构建校验后直接调用 gh release create --verify-tag 发布
  --allow-dirty            仅本地排错使用，跳过 git 工作区干净检查（不可与发布同用）
  --skip-dmg               跳过 DMG 打包（仅本地调试更新包，不可与发布同用）
  --output-dir <dir>       覆盖默认输出目录 release/v<version>（必须为不存在或空目录，绝不递归删除已有目录）
`);
}

function run(command, args, options = {}) {
  return execFileSync(command, args, { cwd: root, stdio: "inherit", ...options });
}

function capture(command, args, options = {}) {
  return execFileSync(command, args, { cwd: root, encoding: "utf8", ...options }).trim();
}

function findSingleMatching(dir, predicate, description) {
  if (!existsSync(dir)) throw new Error(`Missing build directory: ${dir}`);
  const matches = readdirSync(dir).filter(predicate).sort();
  if (matches.length !== 1) {
    throw new Error(`Expected exactly one ${description} in ${dir}, found ${matches.length}: ${matches.join(", ")}`);
  }
  return path.join(dir, matches[0]);
}

function verifyTagMatchesCommit(tag, expectedCommit, repo) {
  let localCommit;
  try {
    localCommit = capture("git", ["rev-parse", `${tag}^{commit}`]);
  } catch {
    throw new Error(`Local git tag ${tag} does not exist. Create and push tag ${tag} pointing to ${expectedCommit} first.`);
  }
  if (localCommit !== expectedCommit) {
    throw new Error(`Local git tag ${tag} points to ${localCommit}, expected build commit ${expectedCommit}`);
  }

  const remoteUrl = `https://github.com/${repo}.git`;
  const lsRemote = capture("git", ["ls-remote", "--tags", remoteUrl, `refs/tags/${tag}`, `refs/tags/${tag}^{}`]);
  const remoteCommit = resolveRemoteTagCommit(lsRemote, tag);
  if (!remoteCommit) {
    throw new Error(`Remote GitHub tag ${tag} was not found on ${remoteUrl}. Push tag ${tag} before publishing.`);
  }
  if (remoteCommit !== expectedCommit) {
    throw new Error(`Remote GitHub tag ${tag} points to ${remoteCommit}, expected build commit ${expectedCommit}`);
  }
}

/** 构造隔离的正式构建环境：锁定目标目录并清理可改写编译配置的 Cargo profile / RUSTFLAGS 环境变量。 */
function buildIsolatedCargoEnv(extra = {}) {
  const env = { ...process.env, ...extra, CI: "true", CARGO_TARGET_DIR: RELEASE_TARGET_DIR };
  for (const key of Object.keys(env)) {
    if (
      key.startsWith("CARGO_PROFILE_")
      || key === "CARGO_BUILD_TARGET_DIR"
      || key === "RUSTFLAGS"
      || key === "CARGO_ENCODED_RUSTFLAGS"
    ) {
      delete env[key];
    }
  }
  return env;
}

function publishVerifiedArtifacts({
  outDir,
  version,
  notesFile,
  notes,
  expectedPubkey,
  expectedReviewSha256,
}) {
  const { buildCommit, uploadPaths } = verifyStagedReleaseDirectory({
    outDir,
    version,
    notes,
    expectedPubkey,
    expectedReviewSha256,
    repo: DEFAULT_GITHUB_REPO,
  });

  const tag = `v${version}`;
  verifyTagMatchesCommit(tag, buildCommit, DEFAULT_GITHUB_REPO);
  run("gh", ["auth", "status"]);

  console.log(`\n==> Publishing verified stable GitHub Release ${tag} (commit ${buildCommit})...`);
  run("gh", [
    "release",
    "create",
    tag,
    ...uploadPaths,
    "--verify-tag",
    "--repo",
    DEFAULT_GITHUB_REPO,
    "--title",
    tag,
    "--notes-file",
    notesFile,
  ]);
  console.log(`\nPublished stable release ${tag} to https://github.com/${DEFAULT_GITHUB_REPO}/releases/tag/${tag}`);
}

function main() {
  const args = parseReleaseArgs(process.argv.slice(2));
  if (args.help) {
    printHelp();
    return;
  }
  if (process.platform !== "darwin") {
    throw new Error("macOS universal release preparation must run on macOS");
  }

  const notesFile = path.resolve(args.notesPath);
  if (!existsSync(notesFile)) throw new Error(`Release notes file not found: ${notesFile}`);
  const notes = readFileSync(notesFile, "utf8").trim();
  if (!notes) throw new Error(`Release notes file is empty: ${notesFile}`);

  const packageJson = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));
  const cargoToml = readFileSync(path.join(root, "src-tauri/Cargo.toml"), "utf8");
  const coreCargoToml = readFileSync(path.join(root, "src-tauri/core/Cargo.toml"), "utf8");
  const tauriConf = JSON.parse(readFileSync(path.join(root, "src-tauri/tauri.conf.json"), "utf8"));
  const version = validateVersions({
    packageJsonVersion: packageJson.version,
    cargoVersion: parseCargoVersion(cargoToml),
    coreCargoVersion: parseCargoVersion(coreCargoToml),
    tauriVersion: tauriConf.version,
  });

  // 正式客户端信任公钥必须直接来自 tauri.conf.json，且严格符合客户端 Base64 与 minisign 格式，不允许命令行覆盖绕过。
  const updaterConf = tauriConf.plugins?.updater ?? {};
  const configPubkey = updaterConf.pubkey;
  if (typeof configPubkey !== "string" || !configPubkey.length) {
    throw new Error("src-tauri/tauri.conf.json plugins.updater.pubkey is empty. Generate an Ed25519 keypair with `npx tauri signer generate` and configure the public key first.");
  }
  decodeMinisignPubkey(configPubkey);
  if (updaterConf.requireSignedVersion !== true) {
    throw new Error("src-tauri/tauri.conf.json plugins.updater.requireSignedVersion must be true for formal releases");
  }
  if (updaterConf.dangerousInsecureTransportProtocol === true) {
    throw new Error("src-tauri/tauri.conf.json must not enable dangerousInsecureTransportProtocol in formal releases");
  }

  if (!args.allowDirty) {
    const dirty = capture("git", ["status", "--porcelain"]);
    if (dirty) {
      throw new Error(`Working tree is not clean. Commit or stash changes first (or pass --allow-dirty for local dry-runs):\n${dirty}`);
    }
  }

  const outDir = path.resolve(root, args.outputDir ?? path.join("release", `v${version}`));
  const notesSha256 = sha256Buffer(Buffer.from(notes, "utf8"));

  // 直接发布先前已验收产物的路径：绝不重新构建，通过单一 --review-sha256 同步锁定 commit、来源标志、摘要与全部资产。
  if (args.publishExisting) {
    publishVerifiedArtifacts({
      outDir,
      version,
      notesFile,
      notes,
      expectedPubkey: configPubkey,
      expectedReviewSha256: args.reviewSha256,
    });
    return;
  }

  // 构建前先检查目标输出目录安全且为空，绝不递归删除已有目录。
  assertSafeFreshOutputDir(outDir, root);

  const buildCommit = capture("git", ["rev-parse", "HEAD"]);
  if (args.publish) {
    verifyTagMatchesCommit(`v${version}`, buildCommit, DEFAULT_GITHUB_REPO);
  }

  const inlineKey = String(process.env.TAURI_SIGNING_PRIVATE_KEY ?? "").trim();
  const keyPath = String(process.env.TAURI_SIGNING_PRIVATE_KEY_PATH ?? "").trim();
  if (!inlineKey && !keyPath) {
    throw new Error("Missing signing private key. Set TAURI_SIGNING_PRIVATE_KEY_PATH (recommended) or TAURI_SIGNING_PRIVATE_KEY before running release:prepare.");
  }
  const resolvedKeyPath = keyPath ? path.resolve(keyPath) : "";
  if (resolvedKeyPath && !existsSync(resolvedKeyPath)) {
    throw new Error(`Signing private key file does not exist: ${resolvedKeyPath}`);
  }
  const tauriSigningPrivateKey = inlineKey || resolvedKeyPath;

  // 构建前清空独立 target-release 的 bundle 目录，确保每次都产出全新 bundle 与 bundle_dmg.sh，绝不误拾残留旧包。
  const releaseBundleRoot = path.join(RELEASE_TARGET_DIR, "universal-apple-darwin/release/bundle");
  rmSync(releaseBundleRoot, { recursive: true, force: true });

  console.log(`\n==> Building macOS Universal release v${version} (commit ${buildCommit}) into ${RELEASE_TARGET_DIR}...`);
  const tauriBin = path.join(root, "node_modules/.bin/tauri");
  run(
    tauriBin,
    [
      "build",
      "--ci",
      "--target",
      "universal-apple-darwin",
      "--bundles",
      args.skipDmg ? "app" : "app,dmg",
      "--config",
      JSON.stringify({ bundle: { createUpdaterArtifacts: true } }),
      "--",
      "--offline",
      "--locked",
    ],
    { env: buildIsolatedCargoEnv({ TAURI_SIGNING_PRIVATE_KEY: tauriSigningPrivateKey }) },
  );

  const macosBundleDir = path.join(releaseBundleRoot, "macos");
  const appBundle = path.join(macosBundleDir, `${tauriConf.productName}.app`);
  if (!existsSync(appBundle)) throw new Error(`Expected built app bundle not found: ${appBundle}`);

  const builtArchive = findSingleMatching(macosBundleDir, name => name.endsWith(".app.tar.gz"), ".app.tar.gz updater archive");
  const builtSig = `${builtArchive}.sig`;
  if (!existsSync(builtSig)) throw new Error(`Expected signature file not found: ${builtSig}`);

  run("codesign", ["--verify", "--deep", "--strict", "--all-architectures", appBundle]);
  const plistVersion = capture("/usr/libexec/PlistBuddy", [
    "-c",
    "Print :CFBundleShortVersionString",
    path.join(appBundle, "Contents/Info.plist"),
  ]);
  if (plistVersion !== version) {
    throw new Error(`Built app Info.plist version (${plistVersion}) does not match ${version}`);
  }

  const archiveFileName = `Agent-Session-Manager_${version}_universal.app.tar.gz`;
  const sigFileName = `${archiveFileName}.sig`;
  const dmgFileName = `Agent-Session-Manager_${version}_universal.dmg`;
  const manifestFileName = "latest.json";
  const checksumsFileName = "SHA256SUMS.txt";

  // 先在独立临时目录完成全部打包、清单生成与真密码学验签，全部通过后再落盘到全新输出目录。
  const stageDir = mkdtempSync(path.join(tmpdir(), "asm-release-stage-"));
  let sums;
  let reviewSha256;
  try {
    const stageArchive = path.join(stageDir, archiveFileName);
    const stageSig = path.join(stageDir, sigFileName);
    const stageDmg = path.join(stageDir, dmgFileName);
    const stageManifest = path.join(stageDir, manifestFileName);
    const stageChecksums = path.join(stageDir, checksumsFileName);
    const stageMeta = path.join(stageDir, METADATA_FILE);

    copyFileSync(builtArchive, stageArchive);
    copyFileSync(builtSig, stageSig);

    if (!args.skipDmg) {
      console.log(`\n==> Packaging DMG installer with Finder layout...`);
      run(process.execPath, [path.join(root, "scripts/package-dmg.mjs"), appBundle, stageDmg], {
        env: buildIsolatedCargoEnv(),
      });
    }

    const signature = readFileSync(stageSig, "utf8").trim();
    const archiveBytes = readFileSync(stageArchive);
    const manifest = buildLatestManifest({
      version,
      notes,
      pubDate: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
      archiveFileName,
      signature,
      repo: DEFAULT_GITHUB_REPO,
    });
    validateLatestManifest(manifest, version, {
      expectedArchiveUrl: expectedReleaseAssetUrl(version, archiveFileName, DEFAULT_GITHUB_REPO),
      expectedRepo: DEFAULT_GITHUB_REPO,
      archiveBytes,
      pubkey: configPubkey,
      requireSignedVersion: true,
    });
    writeFileSync(stageManifest, `${JSON.stringify(manifest, null, 2)}\n`, "utf8");

    const releaseFiles = [
      ...(args.skipDmg ? [] : [dmgFileName]),
      archiveFileName,
      sigFileName,
      manifestFileName,
    ];
    sums = releaseFiles.map(fileName => ({
      fileName,
      hash: sha256Buffer(readFileSync(path.join(stageDir, fileName))),
    }));
    writeFileSync(stageChecksums, formatSha256Sums(sums), "utf8");
    const checksumsSha256 = sha256Buffer(readFileSync(stageChecksums));

    writeFileSync(
      stageMeta,
      `${JSON.stringify({
        version,
        commit: buildCommit,
        allowDirty: args.allowDirty,
        skipDmg: args.skipDmg,
        notesSha256,
        pubkey: configPubkey,
        checksumsSha256,
        files: releaseFiles,
      }, null, 2)}\n`,
      "utf8",
    );
    reviewSha256 = sha256Buffer(readFileSync(stageMeta));

    assertSafeFreshOutputDir(outDir, root);
    mkdirSync(outDir, { recursive: true });
    for (const fileName of [...releaseFiles, checksumsFileName, METADATA_FILE]) {
      copyFileSync(path.join(stageDir, fileName), path.join(outDir, fileName));
    }
  } finally {
    rmSync(stageDir, { recursive: true, force: true });
  }

  console.log(`\n==> Verified Ed25519 signature, signed version, RFC 3339 manifest, and exact GitHub URLs against tauri.conf.json pubkey.`);
  console.log(`==> Release v${version} (commit ${buildCommit}) artifacts staged in ${outDir}:`);
  for (const { hash, fileName } of sums) {
    console.log(`  ${hash}  ${fileName}`);
  }
  console.log(`  Review record (${METADATA_FILE}) SHA-256: ${reviewSha256}`);

  if (args.publish) {
    publishVerifiedArtifacts({
      outDir,
      version,
      notesFile,
      notes,
      expectedPubkey: configPubkey,
      expectedReviewSha256: reviewSha256,
    });
  } else {
    console.log(`\nLocal verification complete. After reviewing artifacts and pushing tag v${version}, publish the exact reviewed bundle with:`);
    console.log(`  npm run release:publish -- --notes ${args.notesPath} --review-sha256 ${reviewSha256}`);
  }
}

main();
