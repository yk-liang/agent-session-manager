import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildLatestManifest, validateLatestManifest } from "./release-lib.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
// 使用独立 target 目录隔离演练构建，绝不污染正式 release/target 目录。
const REHEARSAL_TARGET_DIR = path.join(root, "src-tauri/target-rehearsal");
const REHEARSAL_BUNDLE_ID = "com.liangyukun.agent-session-manager.rehearsal";

const HOST_DATA_ENV_KEYS = [
  "CODEX_HOME",
  "CODEX_SQLITE_HOME",
  "CLAUDE_CONFIG_DIR",
  "PI_CODING_AGENT_DIR",
  "OPENCODE_DATA_DIR",
  "ANTIGRAVITY_DATA_DIR",
  "XDG_CONFIG_HOME",
  "XDG_DATA_HOME",
  "XDG_CACHE_HOME",
];

function parseArgs(argv) {
  let launch = false;
  let universal = false;
  let keep = false;
  for (const arg of argv) {
    if (arg === "--launch") launch = true;
    else if (arg === "--universal") universal = true;
    else if (arg === "--keep") keep = true;
    else if (arg === "--help" || arg === "-h") {
      console.log(`Usage: npm run rehearse:update -- [--launch] [--universal] [--keep]
  默认执行全自动真包演练（隔离构建目录 src-tauri/target-rehearsal，显式启用 updater-rehearsal feature）：
  构建两个临时签名 .app（当前版与下一补丁版），经 127.0.0.1 HTTP 服务验证清单拉取、
  Ed25519 验签与篡改拦截、签名版本绑定、codesign --verify 复核以及真实 .app 原子替换。
  --launch     以隔离的 Bundle ID 与隔离环境变量启动旧版真实 GUI，验证更新后新版进程从演练路径拉起
  --universal  构建双架构 universal-apple-darwin（默认仅构建本机架构以加快演练）
  --keep       结束后保留临时目录便于排查`);
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return { launch, universal, keep };
}

function nextPatchVersion(version) {
  const parts = version.split(".").map(n => Number.parseInt(n, 10));
  if (parts.length !== 3 || parts.some(Number.isNaN)) {
    throw new Error(`Expected X.Y.Z version, got ${version}`);
  }
  return `${parts[0]}.${parts[1]}.${parts[2] + 1}`;
}

function run(command, args, options = {}) {
  return execFileSync(command, args, { cwd: root, stdio: "inherit", ...options });
}

async function runAsync(command, args, options = {}) {
  const child = spawn(command, args, { cwd: root, stdio: "inherit", ...options });
  const [code, signal] = await once(child, "exit");
  if (code !== 0) {
    throw new Error(`${command} ${args.join(" ")} failed (${signal ?? code})`);
  }
}

function capture(command, args, options = {}) {
  return execFileSync(command, args, { cwd: root, encoding: "utf8", ...options }).trim();
}

function defaultTarget() {
  return process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin";
}

function readBundleVersion(appPath) {
  return capture("/usr/libexec/PlistBuddy", [
    "-c",
    "Print :CFBundleShortVersionString",
    path.join(appPath, "Contents/Info.plist"),
  ]);
}

/** 按精确可执行文件路径（`ps -axo pid=,comm=`）查找正在运行的新版演练进程，避免 `pgrep -f` 误匹配参数中含路径的其他进程。 */
function findRunningPidsForBinary(binaryPath, excludePid) {
  try {
    const out = execFileSync("/bin/ps", ["-axo", "pid=,comm="], { encoding: "utf8" });
    const pids = [];
    for (const rawLine of out.split(/\r?\n/)) {
      const match = rawLine.match(/^\s*(\d+)\s+(.+?)\s*$/);
      if (!match) continue;
      const pid = Number.parseInt(match[1], 10);
      const comm = match[2];
      if (comm === binaryPath && pid !== excludePid && pid !== process.pid) {
        pids.push(pid);
      }
    }
    return pids;
  } catch {
    return [];
  }
}

function isPidAlive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function terminateAndWait(pid, timeoutMs = 5_000) {
  if (!pid || !isPidAlive(pid)) return;
  try { process.kill(pid, "SIGTERM"); } catch {}
  const killAt = Date.now() + Math.min(3_000, timeoutMs);
  const deadline = Date.now() + timeoutMs;
  let sentKill = false;
  while (Date.now() < deadline && isPidAlive(pid)) {
    if (!sentKill && Date.now() >= killAt) {
      sentKill = true;
      try { process.kill(pid, "SIGKILL"); } catch {}
    }
    await new Promise(resolve => setTimeout(resolve, 100));
  }
}

async function waitForRelaunchedPid(binaryPath, oldPid, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const pids = findRunningPidsForBinary(binaryPath, oldPid);
    if (pids.length > 0) return pids[0];
    await new Promise(resolve => setTimeout(resolve, 200));
  }
  return null;
}

async function waitForPidExit(pid) {
  while (isPidAlive(pid)) {
    await new Promise(resolve => setTimeout(resolve, 250));
  }
}

/** 构造隔离的初次 GUI 演练环境变量：清空本机所有 Agent 数据目录覆盖变量并指向临时目录。 */
function buildIsolatedLaunchEnv(fakeHome, endpoint) {
  const env = { ...process.env };
  for (const key of HOST_DATA_ENV_KEYS) {
    delete env[key];
  }
  const isolated = {
    HOME: fakeHome,
    XDG_CONFIG_HOME: path.join(fakeHome, ".config"),
    XDG_DATA_HOME: path.join(fakeHome, ".local/share"),
    XDG_CACHE_HOME: path.join(fakeHome, ".cache"),
    CODEX_HOME: path.join(fakeHome, ".codex"),
    CLAUDE_CONFIG_DIR: path.join(fakeHome, ".claude"),
    PI_CODING_AGENT_DIR: path.join(fakeHome, ".pi/agent"),
    OPENCODE_DATA_DIR: path.join(fakeHome, ".local/share/opencode"),
    ANTIGRAVITY_DATA_DIR: path.join(fakeHome, ".gemini/antigravity/conversations"),
    ASM_UPDATER_TEST_ENDPOINT: endpoint,
  };
  for (const dir of Object.values(isolated)) {
    if (dir !== endpoint) mkdirSync(dir, { recursive: true });
  }
  mkdirSync(path.join(fakeHome, "Library/Application Support"), { recursive: true });
  return { ...env, ...isolated };
}

async function startStaticServer(serveDir) {
  const server = createServer((req, res) => {
    const pathname = new URL(req.url ?? "/", "http://127.0.0.1").pathname;
    const fileName = path.basename(pathname);
    const fullPath = path.join(serveDir, fileName);
    if (!fileName || !existsSync(fullPath)) {
      res.writeHead(404);
      res.end("Not Found");
      return;
    }
    const contentType = fileName.endsWith(".json") ? "application/json" : "application/octet-stream";
    const data = readFileSync(fullPath);
    res.writeHead(200, { "Content-Type": contentType, "Content-Length": data.length });
    res.end(data);
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  return { server, port: address.port };
}

async function main() {
  if (process.platform !== "darwin") {
    throw new Error("Update rehearsal requires macOS");
  }
  const { launch, universal, keep } = parseArgs(process.argv.slice(2));
  const tauriConf = JSON.parse(readFileSync(path.join(root, "src-tauri/tauri.conf.json"), "utf8"));
  const currentVersion = tauriConf.version;
  const targetVersion = nextPatchVersion(currentVersion);
  const target = universal ? "universal-apple-darwin" : defaultTarget();
  const tauriBin = path.join(root, "node_modules/.bin/tauri");
  const bundleRoot = path.join(REHEARSAL_TARGET_DIR, target, "release/bundle");
  const bundleDir = path.join(bundleRoot, "macos");
  const buildEnvBase = {
    ...process.env,
    CI: "true",
    CARGO_TARGET_DIR: REHEARSAL_TARGET_DIR,
  };
  delete buildEnvBase.CARGO_BUILD_TARGET_DIR;

  const workspace = mkdtempSync(path.join(tmpdir(), "asm-update-rehearsal-"));
  let httpServer;
  let oldGuiPid = null;
  let relaunchedPid = null;
  try {
    // 1. 生成仅本次演练使用的临时 Ed25519 密钥对（不触碰仓库或用户私钥）。
    const keyFile = path.join(workspace, "rehearsal.key");
    run(tauriBin, ["signer", "generate", "--ci", "--force", "-w", keyFile]);
    const pubkey = readFileSync(`${keyFile}.pub`, "utf8").trim();

    // 演练专用配置：仅在演练包中启用回环 HTTP、updater-rehearsal 端点覆盖 feature 与隔离 Bundle ID（GUI 模式）。
    const rehearsalUpdaterConfig = {
      pubkey,
      requireSignedVersion: true,
      dangerousInsecureTransportProtocol: true,
    };
    const identifierOverride = launch ? { identifier: REHEARSAL_BUNDLE_ID } : {};

    // 2. 构建当前版本（旧版）真实 .app 并拷贝至临时安装目录。
    rmSync(bundleRoot, { recursive: true, force: true });
    console.log(`\n==> [1/4] Building isolated old app v${currentVersion} (${target}) into target-rehearsal...`);
    run(tauriBin, [
      "build",
      "--ci",
      "--target",
      target,
      "--bundles",
      "app",
      "--features",
      "updater-rehearsal",
      "--config",
      JSON.stringify({
        ...identifierOverride,
        build: { beforeBuildCommand: "npm run build" },
        plugins: { updater: rehearsalUpdaterConfig },
      }),
      "--",
      "--offline",
      "--locked",
    ], { env: buildEnvBase });

    const builtApp = path.join(bundleDir, `${tauriConf.productName}.app`);
    const installDir = path.join(workspace, "install");
    mkdirSync(installDir, { recursive: true });
    const installedApp = path.join(installDir, `${tauriConf.productName}.app`);
    run("ditto", [builtApp, installedApp]);

    // 3. 构建下一补丁版本（新版）真实 .app 与签名更新包（.app.tar.gz + .sig）。
    rmSync(bundleRoot, { recursive: true, force: true });
    console.log(`\n==> [2/4] Building isolated signed update artifact v${targetVersion} (${target})...`);
    run(tauriBin, [
      "build",
      "--ci",
      "--ignore-version-mismatches",
      "--target",
      target,
      "--bundles",
      "app",
      "--features",
      "updater-rehearsal",
      "--config",
      JSON.stringify({
        ...identifierOverride,
        version: targetVersion,
        build: { beforeBuildCommand: "npm run build" },
        bundle: { createUpdaterArtifacts: true },
        plugins: { updater: rehearsalUpdaterConfig },
      }),
      "--",
      "--offline",
      "--locked",
    ], {
      env: {
        ...buildEnvBase,
        TAURI_SIGNING_PRIVATE_KEY: keyFile,
        TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "",
      },
    });

    const archives = readdirSync(bundleDir).filter(name => name.endsWith(".app.tar.gz"));
    if (archives.length !== 1) {
      throw new Error(`Expected 1 .app.tar.gz in ${bundleDir}, found ${archives.length}`);
    }
    const builtArchive = path.join(bundleDir, archives[0]);
    const builtSig = `${builtArchive}.sig`;

    const serveDir = path.join(workspace, "serve");
    mkdirSync(serveDir, { recursive: true });
    const archiveFileName = `Agent-Session-Manager_${targetVersion}_rehearsal.app.tar.gz`;
    const servedArchive = path.join(serveDir, archiveFileName);
    copyFileSync(builtArchive, servedArchive);
    const signature = readFileSync(builtSig, "utf8").trim();

    const { server, port } = await startStaticServer(serveDir);
    httpServer = server;
    const baseUrl = `http://127.0.0.1:${port}`;
    const expectedArchiveUrl = `${baseUrl}/${archiveFileName}`;
    const manifest = buildLatestManifest({
      version: targetVersion,
      notes: `## 演练版本 v${targetVersion}\n\n- 本地真包应用内更新端到端演练\n- 验证 Ed25519 验签、签名版本绑定、\`codesign --verify\` 与原地原子替换`,
      pubDate: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
      archiveFileName,
      signature,
      baseUrl,
    });
    validateLatestManifest(manifest, targetVersion, {
      expectedArchiveUrl,
      allowHttpLoopback: true,
      archiveBytes: readFileSync(servedArchive),
      pubkey,
      requireSignedVersion: true,
    });
    writeFileSync(path.join(serveDir, "latest.json"), `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
    const endpoint = `${baseUrl}/latest.json`;

    if (launch) {
      const fakeHome = path.join(workspace, "home");
      const binary = path.join(installedApp, "Contents/MacOS/agent-session-manager");
      console.log(`\n==> [3/4] Local manifest ready at ${endpoint}`);
      console.log(`==> Launching isolated GUI v${currentVersion} (bundleId=${REHEARSAL_BUNDLE_ID})`);
      console.log(`    App path:  ${installedApp}`);
      console.log(`    Temp HOME: ${fakeHome}`);
      console.log("    Note: Initial launch isolates HOME and all agent env vars. After /usr/bin/open relaunches via LaunchServices,");
      console.log("          macOS uses the session default HOME while keeping REHEARSAL_BUNDLE_ID storage & single-instance lock isolated.");
      console.log("    Click the update icon in the sidebar footer to test download, replace, and relaunch. Close the upgraded app or press Ctrl+C when done.");

      const startedAt = Date.now();
      const child = spawn(binary, [], {
        stdio: "inherit",
        env: buildIsolatedLaunchEnv(fakeHome, endpoint),
      });
      oldGuiPid = child.pid;
      console.log(`    Old GUI PID: ${child.pid}`);

      const waitForInterrupt = new Promise(resolve => {
        const stop = () => resolve("interrupted");
        process.once("SIGINT", stop);
        process.once("SIGTERM", stop);
      });

      const outcome = await Promise.race([
        once(child, "exit").then(([code, signal]) => ({ type: "exited", code, signal })),
        waitForInterrupt.then(() => ({ type: "interrupted" })),
      ]);

      if (outcome.type === "exited") {
        const elapsed = Date.now() - startedAt;
        const diskVersion = existsSync(path.join(installedApp, "Contents/Info.plist"))
          ? readBundleVersion(installedApp)
          : "missing";
        if (elapsed < 1500 && diskVersion === currentVersion) {
          throw new Error(
            `Rehearsal GUI exited prematurely after ${elapsed}ms (code=${outcome.code}, signal=${outcome.signal}); another rehearsal instance may already be running`,
          );
        }
        console.log(`\n==> Old GUI PID ${child.pid} exited (code=${outcome.code}, signal=${outcome.signal}); on-disk bundle version is now v${diskVersion}`);
        if (diskVersion === targetVersion) {
          console.log(`==> Waiting up to 15s for relaunched v${targetVersion} GUI process from ${installedApp}...`);
          relaunchedPid = await waitForRelaunchedPid(binary, child.pid, 15_000);
          if (!relaunchedPid) {
            throw new Error(
              `Upgraded bundle on disk is v${targetVersion}, but no relaunched GUI process appeared within 15s (check ${path.join(tmpdir(), "agent-session-manager-relaunch.log")})`,
            );
          }
          console.log(`==> PASS: relaunched v${targetVersion} GUI is running (new PID ${relaunchedPid}). Quit the app or press Ctrl+C to clean up.`);
          await Promise.race([waitForPidExit(relaunchedPid), waitForInterrupt]);
        }
      }
      return;
    }

    // 4. 自动化真包演练：使用异步子进程以免阻塞本进程内置 HTTP 服务器的事件循环。
    console.log(`\n==> [3/4] Executing real updater pipeline against ${endpoint}...`);
    await runAsync(
      "cargo",
      ["run", "--offline", "--locked", "--features", "updater-rehearsal", "--example", "rehearse_updater"],
      {
        cwd: path.join(root, "src-tauri"),
        env: {
          ...buildEnvBase,
          ASM_REHEARSAL_OLD_APP: installedApp,
          ASM_REHEARSAL_ENDPOINT: endpoint,
          ASM_REHEARSAL_PUBKEY: pubkey,
          ASM_REHEARSAL_EXPECTED_VERSION: targetVersion,
        },
      },
    );

    // 5. 核验替换后的磁盘上 .app 版本号与签名完整无损。
    console.log(`\n==> [4/4] Verifying replaced bundle on disk...`);
    const replacedVersion = readBundleVersion(installedApp);
    if (replacedVersion !== targetVersion) {
      throw new Error(`Expected replaced bundle version ${targetVersion}, got ${replacedVersion}`);
    }
    run("codesign", ["--verify", "--deep", "--strict", "--all-architectures", installedApp]);
    console.log(`\nPASS: real macOS .app updated atomically from v${currentVersion} to v${replacedVersion} with Ed25519 + signed version + codesign verification!`);
  } finally {
    await terminateAndWait(oldGuiPid);
    await terminateAndWait(relaunchedPid);
    await new Promise(resolve => httpServer ? httpServer.close(() => resolve()) : resolve());
    if (!keep) {
      rmSync(workspace, { recursive: true, force: true });
    } else {
      console.log(`Kept rehearsal workspace at ${workspace}`);
    }
  }
}

await main();
