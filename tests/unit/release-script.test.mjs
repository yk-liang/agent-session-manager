import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  assertSafeFreshOutputDir,
  buildLatestManifest,
  decodeStrictBase64,
  expectedReleaseAssetUrl,
  formatSha256Sums,
  isValidRfc3339Timestamp,
  METADATA_FILE,
  parseCargoVersion,
  parseReleaseArgs,
  parseSha256Sums,
  resolveRemoteTagCommit,
  sha256Buffer,
  validateLatestManifest,
  validateStagedReleaseMetadata,
  validateVersions,
  verifyMinisignSignature,
  verifyStagedReleaseDirectory,
} from "../../scripts/release-lib.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));
const tauriBin = path.join(root, "node_modules/.bin/tauri");

test("parseCargoVersion reads [package].version without matching dependency versions", () => {
  const toml = `
[dependencies]
tauri = { version = "2.13.0" }

[package]
name = "agent-session-manager"
version = "0.1.42"
`;
  assert.equal(parseCargoVersion(toml), "0.1.42");
});

test("validateVersions requires exact match across all three manifests and stable SemVer", () => {
  assert.equal(
    validateVersions({ packageJsonVersion: "0.1.42", cargoVersion: "0.1.42", tauriVersion: "0.1.42" }),
    "0.1.42",
  );
  assert.throws(() => validateVersions({ packageJsonVersion: "0.1.42", cargoVersion: "0.1.41", tauriVersion: "0.1.42" }));
  assert.throws(() => validateVersions({ packageJsonVersion: "0.1.42-beta.1", cargoVersion: "0.1.42-beta.1", tauriVersion: "0.1.42-beta.1" }));
});

test("assertSafeFreshOutputDir rejects repo root, filesystem root, and non-empty directories", () => {
  const dir = mkdtempSync(path.join(tmpdir(), "asm-outdir-test-"));
  try {
    assert.throws(() => assertSafeFreshOutputDir(root, root), /unsafe output directory/);
    assert.throws(() => assertSafeFreshOutputDir("/", root), /unsafe output directory/);
    const nonEmpty = path.join(dir, "existing");
    mkdirSync(nonEmpty);
    writeFileSync(path.join(nonEmpty, "keep.txt"), "important");
    assert.throws(() => assertSafeFreshOutputDir(nonEmpty, root), /not empty/);

    const empty = path.join(dir, "empty");
    mkdirSync(empty);
    assert.equal(assertSafeFreshOutputDir(empty, root), path.resolve(empty));

    const fresh = path.join(dir, "fresh-release");
    assert.equal(assertSafeFreshOutputDir(fresh, root), path.resolve(fresh));
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("parseReleaseArgs enforces required --notes, --review-sha256, and rejects unsafe or unknown flags", () => {
  const digest = "a".repeat(64);
  assert.throws(() => parseReleaseArgs([]));
  assert.throws(() => parseReleaseArgs(["--notes", "notes.md", "--publish", "--allow-dirty"]));
  assert.throws(() => parseReleaseArgs(["--notes", "notes.md", "--publish", "--skip-dmg"]));
  assert.throws(() => parseReleaseArgs(["--notes", "notes.md", "--publish", "--publish-existing", "--review-sha256", digest]));
  assert.throws(() => parseReleaseArgs(["--notes", "notes.md", "--publish-existing"]));
  assert.throws(() => parseReleaseArgs(["--notes", "notes.md", "--publish-existing", "--review-sha256", "short"]));
  assert.throws(() => parseReleaseArgs(["--notes", "notes.md", "--review-sha256", digest]));
  assert.throws(() => parseReleaseArgs(["--notes", "notes.md", "--verify-pubkey", "ANY"]), /Unknown argument/);
  assert.deepEqual(parseReleaseArgs(["--notes", "release/notes/v0.1.42.md", "--publish-existing", "--review-sha256", digest.toUpperCase()]), {
    help: false,
    notesPath: "release/notes/v0.1.42.md",
    publish: false,
    publishExisting: true,
    allowDirty: false,
    skipDmg: false,
    outputDir: null,
    reviewSha256: digest,
  });
});

test("decodeStrictBase64 and isValidRfc3339Timestamp enforce client-compatible strict formats", () => {
  const canonical = Buffer.from("hello world").toString("base64");
  assert.equal(decodeStrictBase64(canonical).toString("utf8"), "hello world");
  assert.throws(() => decodeStrictBase64(`${canonical}\n`), /strict Base64/);
  assert.throws(() => decodeStrictBase64(`${canonical.slice(0, 4)}\n${canonical.slice(4)}`), /strict Base64/);
  assert.throws(() => decodeStrictBase64(` ${canonical}`), /strict Base64/);
  assert.throws(() => decodeStrictBase64("YWJjZA"), /strict Base64/);

  assert.equal(isValidRfc3339Timestamp("2026-12-12T08:00:00Z"), true);
  assert.equal(isValidRfc3339Timestamp("2026-12-12T08:00:00+08:00"), true);
  assert.equal(isValidRfc3339Timestamp("2026-12-12"), false);
  assert.equal(isValidRfc3339Timestamp("2026-02-30T08:00:00Z"), false);
});

test("verifyMinisignSignature, validateLatestManifest, and verifyStagedReleaseDirectory enforce cryptographic and metadata bindings", () => {
  const dir = mkdtempSync(path.join(tmpdir(), "asm-sig-test-"));
  try {
    const keyA = path.join(dir, "keyA.key");
    const keyB = path.join(dir, "keyB.key");
    execFileSync(tauriBin, ["signer", "generate", "--ci", "--force", "-w", keyA], { stdio: "ignore" });
    execFileSync(tauriBin, ["signer", "generate", "--ci", "--force", "-w", keyB], { stdio: "ignore" });
    const pubA = readFileSync(`${keyA}.pub`, "utf8").trim();
    const pubB = readFileSync(`${keyB}.pub`, "utf8").trim();

    const version = "0.1.42";
    const archiveName = `Agent-Session-Manager_${version}_universal.app.tar.gz`;
    const sigName = `${archiveName}.sig`;
    const dmgName = `Agent-Session-Manager_${version}_universal.dmg`;
    const archivePath = path.join(dir, archiveName);
    const archiveBytes = Buffer.from("synthetic-updater-archive-bytes-for-ed25519-test");
    writeFileSync(archivePath, archiveBytes);

    // 1. 大写 V 前缀（如 version:V0.1.42）必须拒绝，与客户端 `strip_prefix('v')` 保持同口径。
    execFileSync(tauriBin, ["signer", "sign", "-f", keyA, "-p", "", "--app-version", `V${version}`, archivePath], { stdio: "ignore" });
    const sigUpperV = readFileSync(`${archivePath}.sig`, "utf8").trim();
    assert.throws(() => verifyMinisignSignature(archiveBytes, sigUpperV, pubA, version), /Signed version/);

    // 用密钥 A 绑定版本号 0.1.42 签名。
    execFileSync(tauriBin, ["signer", "sign", "-f", keyA, "-p", "", "--app-version", version, archivePath], { stdio: "ignore" });
    const sigA = readFileSync(`${archivePath}.sig`, "utf8").trim();

    // 正常验签必须通过。
    assert.deepEqual(verifyMinisignSignature(archiveBytes, sigA, pubA, version), { signedVersion: version });

    // 2. 错公钥、非严格 Base64、1 字节篡改、版本号错配、缺少版本号均必须拒绝。
    assert.throws(() => verifyMinisignSignature(archiveBytes, sigA, pubB, version), /Signing key mismatch/);
    assert.throws(() => verifyMinisignSignature(archiveBytes, sigA, `${pubA.slice(0, 16)}\n${pubA.slice(16)}`, version), /strict Base64/);
    assert.throws(() => verifyMinisignSignature(archiveBytes, `${sigA}\n`, pubA, version), /strict Base64/);
    const tampered = Buffer.from(archiveBytes);
    tampered[0] ^= 0xff;
    assert.throws(() => verifyMinisignSignature(tampered, sigA, pubA, version), /signature verification failed/);
    assert.throws(() => verifyMinisignSignature(archiveBytes, sigA, pubA, "0.1.43"), /Signed version/);

    execFileSync(tauriBin, ["signer", "sign", "-f", keyA, "-p", "", archivePath], { stdio: "ignore" });
    const sigNoVersion = readFileSync(`${archivePath}.sig`, "utf8").trim();
    assert.throws(() => verifyMinisignSignature(archiveBytes, sigNoVersion, pubA, version), /missing required signed version/);

    writeFileSync(path.join(dir, sigName), `${sigA}\n`, "utf8");

    // 3. validateLatestManifest 强制 RFC 3339、精确顶层键（禁止 name 别名）、精确平台键与精确 GitHub URL。
    const notes = "## What's New\n\n- In-app updates";
    const expectedUrl = expectedReleaseAssetUrl(version, archiveName);
    const manifest = buildLatestManifest({
      version,
      notes,
      pubDate: "2026-12-12T08:00:00Z",
      archiveFileName: archiveName,
      signature: sigA,
    });
    validateLatestManifest(manifest, version, { expectedArchiveUrl: expectedUrl, archiveBytes, pubkey: pubA });
    assert.throws(() => validateLatestManifest({ ...manifest, name: version }, version, { expectedArchiveUrl: expectedUrl }), /exact keys/);
    assert.throws(() => validateLatestManifest({ ...manifest, pub_date: "2026-12-12" }, version, { expectedArchiveUrl: expectedUrl }), /RFC 3339/);
    assert.throws(() => validateLatestManifest({
      ...manifest,
      platforms: { ...manifest.platforms, "darwin-aarch64-app": { signature: sigA, url: expectedUrl } },
    }, version, { expectedArchiveUrl: expectedUrl }), /exact keys/);
    assert.throws(() => validateLatestManifest({
      ...manifest,
      platforms: {
        "darwin-aarch64": { signature: sigA, url: "https://evil.example/Agent-Session-Manager_0.1.42_universal.app.tar.gz" },
        "darwin-x86_64": { signature: sigA, url: "https://evil.example/Agent-Session-Manager_0.1.42_universal.app.tar.gz" },
      },
    }, version, { archiveBytes, pubkey: pubA }), /https:\/\/github\.com/);

    // 4. verifyStagedReleaseDirectory 通过单一 --review-sha256 同时锁死 commit、来源标志、SHA256SUMS.txt 与四个资产。
    const dmgPath = path.join(dir, dmgName);
    writeFileSync(dmgPath, Buffer.from("reviewed-dmg-bytes"));
    writeFileSync(path.join(dir, "latest.json"), `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
    const buildSums = () => formatSha256Sums([dmgName, archiveName, sigName, "latest.json"].map(fileName => ({
      fileName,
      hash: sha256Buffer(readFileSync(path.join(dir, fileName))),
    })));
    const reviewedSumsText = buildSums();
    writeFileSync(path.join(dir, "SHA256SUMS.txt"), reviewedSumsText, "utf8");
    const reviewedSumsSha256 = sha256Buffer(Buffer.from(reviewedSumsText, "utf8"));
    const reviewedMeta = {
      version,
      commit: "1111111111111111111111111111111111111111",
      allowDirty: false,
      skipDmg: false,
      notesSha256: sha256Buffer(Buffer.from(notes, "utf8")),
      pubkey: pubA,
      checksumsSha256: reviewedSumsSha256,
      files: [dmgName, archiveName, sigName, "latest.json"],
    };
    const metaPath = path.join(dir, METADATA_FILE);
    writeFileSync(metaPath, `${JSON.stringify(reviewedMeta, null, 2)}\n`, "utf8");
    const reviewSha256 = sha256Buffer(readFileSync(metaPath));

    const verified = verifyStagedReleaseDirectory({
      outDir: dir,
      version,
      notes,
      expectedPubkey: pubA,
      expectedReviewSha256: reviewSha256,
    });
    assert.equal(verified.buildCommit, reviewedMeta.commit);
    assert.equal(verified.uploadPaths.length, 5);

    // 保持 4 个资产和 SHA256SUMS.txt 不变，仅替换 BUILD_METADATA.json 中的 commit，必须被 --review-sha256 拒绝！
    writeFileSync(metaPath, `${JSON.stringify({ ...reviewedMeta, commit: "2222222222222222222222222222222222222222" }, null, 2)}\n`, "utf8");
    assert.throws(() => verifyStagedReleaseDirectory({
      outDir: dir,
      version,
      notes,
      expectedPubkey: pubA,
      expectedReviewSha256: reviewSha256,
    }), /review digest mismatch/);

    // 恢复原元数据，但篡改 DMG 并重算 SHA256SUMS.txt，同样必须失败！
    writeFileSync(metaPath, `${JSON.stringify(reviewedMeta, null, 2)}\n`, "utf8");
    writeFileSync(dmgPath, Buffer.from("tampered-dmg-after-review"));
    writeFileSync(path.join(dir, "SHA256SUMS.txt"), buildSums(), "utf8");
    assert.throws(() => verifyStagedReleaseDirectory({
      outDir: dir,
      version,
      notes,
      expectedPubkey: pubA,
      expectedReviewSha256: reviewSha256,
    }), /SHA256SUMS\.txt digest mismatch/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("validateStagedReleaseMetadata requires explicit allowDirty=false, skipDmg=false, and checksumsSha256", () => {
  const base = {
    version: "0.1.42",
    commit: "0123456789abcdef0123456789abcdef01234567",
    allowDirty: false,
    skipDmg: false,
    pubkey: "PUBKEY",
    notesSha256: "b".repeat(64),
    checksumsSha256: "c".repeat(64),
  };
  const opts = { expectedVersion: "0.1.42", expectedPubkey: "PUBKEY", expectedNotesSha256: "b".repeat(64) };
  assert.deepEqual(validateStagedReleaseMetadata(base, opts), {
    commit: base.commit,
    checksumsSha256: base.checksumsSha256,
  });

  const { allowDirty: _a, ...missingAllowDirty } = base;
  const { skipDmg: _s, ...missingSkipDmg } = base;
  const { checksumsSha256: _c, ...missingChecksums } = base;
  assert.throws(() => validateStagedReleaseMetadata(missingAllowDirty, opts), /allowDirty=false/);
  assert.throws(() => validateStagedReleaseMetadata({ ...base, allowDirty: true }, opts), /allowDirty=false/);
  assert.throws(() => validateStagedReleaseMetadata(missingSkipDmg, opts), /skipDmg=false/);
  assert.throws(() => validateStagedReleaseMetadata({ ...base, skipDmg: true }, opts), /skipDmg=false/);
  assert.throws(() => validateStagedReleaseMetadata(missingChecksums, opts), /checksumsSha256/);
  assert.throws(() => validateStagedReleaseMetadata({ ...base, pubkey: "OTHER" }, opts), /pubkey/);
  assert.throws(() => validateStagedReleaseMetadata({ ...base, commit: "not-a-sha" }, opts), /commit SHA/);
});

test("formatSha256Sums and parseSha256Sums round-trip checksums", () => {
  const hash = sha256Buffer(Buffer.from("hello"));
  const text = formatSha256Sums([{ hash, fileName: "latest.json" }]);
  assert.equal(
    text,
    "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824  latest.json\n",
  );
  assert.deepEqual(parseSha256Sums(text), [{ hash, fileName: "latest.json" }]);
  assert.throws(() => parseSha256Sums("not-a-valid-line"));
});

test("resolveRemoteTagCommit resolves both lightweight and annotated tags", () => {
  const annotated = [
    "1111111111111111111111111111111111111111\trefs/tags/v0.1.42",
    "2222222222222222222222222222222222222222\trefs/tags/v0.1.42^{}",
  ].join("\n");
  assert.equal(resolveRemoteTagCommit(annotated, "v0.1.42"), "2222222222222222222222222222222222222222");

  const lightweight = "3333333333333333333333333333333333333333\trefs/tags/v0.1.42\n";
  assert.equal(resolveRemoteTagCommit(lightweight, "v0.1.42"), "3333333333333333333333333333333333333333");
  assert.equal(resolveRemoteTagCommit("", "v0.1.42"), null);
});
