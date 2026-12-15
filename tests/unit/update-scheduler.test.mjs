import test from "node:test";
import assert from "node:assert/strict";
import {
  FOCUS_COOLDOWN_MS,
  INITIAL_CHECK_DELAY_MS,
  PERIODIC_CHECK_INTERVAL_MS,
  UpdateCheckScheduler,
} from "../../src/updateScheduler.ts";
import {
  compareVersions,
  isVersionSkipped,
  menuCheckToast,
  readyDivergence,
  sidebarUpdateIndicator,
} from "../../src/updateModel.ts";

function fakeClock() {
  let now = 0;
  let nextId = 0;
  const timers = new Map();
  const clock = {
    now: () => now,
    later: (callback, delay) => {
      const id = ++nextId;
      timers.set(id, { at: now + delay, callback });
      return id;
    },
    cancel: id => timers.delete(id),
  };
  return {
    clock,
    timers,
    tick: async ms => {
      const end = now + ms;
      for (;;) {
        const next = [...timers].sort((a, b) => a[1].at - b[1].at)[0];
        if (!next || next[1].at > end) break;
        now = Math.max(now, next[1].at);
        timers.delete(next[0]);
        next[1].callback();
        await Promise.resolve();
        await Promise.resolve();
      }
      now = Math.max(now, end);
      await Promise.resolve();
      await Promise.resolve();
    },
  };
}

function makeInfo(version, artifactId = `${version}#a`) {
  return {
    artifactId,
    currentVersion: "0.1.41",
    version,
    pubDate: null,
    notes: "",
    releaseUrl: `https://github.com/yk-liang/agent-session-manager/releases/tag/v${version}`,
  };
}

function makeState(overrides = {}) {
  return {
    seq: 1,
    currentVersion: "0.1.41",
    check: {
      id: 1,
      inFlight: false,
      source: "menu",
      checkedAt: 1000,
      outcome: { kind: "idle" },
    },
    candidate: null,
    task: { kind: "idle" },
    ...overrides,
  };
}

test("scheduler runs initial check after 5s, periodic check every 6h, and throttles focus checks to 1h", async () => {
  const time = fakeClock();
  let checks = 0;
  const scheduler = new UpdateCheckScheduler(async () => { checks++; }, time.clock);
  scheduler.setEnabled(true);

  scheduler.notifyFocus();
  await time.tick(INITIAL_CHECK_DELAY_MS - 1);
  assert.equal(checks, 0);
  await time.tick(1);
  assert.equal(checks, 1);

  await time.tick(FOCUS_COOLDOWN_MS - 1);
  scheduler.notifyFocus();
  assert.equal(checks, 1);

  await time.tick(1);
  scheduler.notifyFocus();
  await Promise.resolve();
  assert.equal(checks, 2);

  await time.tick(PERIODIC_CHECK_INTERVAL_MS - 1);
  assert.equal(checks, 2);
  await time.tick(1);
  assert.equal(checks, 3);

  scheduler.dispose();
  await time.tick(PERIODIC_CHECK_INTERVAL_MS * 2);
  assert.equal(checks, 3);
  assert.equal(time.timers.size, 0);
});

test("disabling auto check cancels timers; manual check completion resets focus cooldown", async () => {
  const time = fakeClock();
  let checks = 0;
  const scheduler = new UpdateCheckScheduler(async () => { checks++; }, time.clock);
  scheduler.setEnabled(true);
  scheduler.setEnabled(false);
  await time.tick(INITIAL_CHECK_DELAY_MS * 2);
  assert.equal(checks, 0);
  assert.equal(time.timers.size, 0);

  scheduler.recordManualCheckFinished();
  scheduler.setEnabled(true);
  await time.tick(FOCUS_COOLDOWN_MS - 1);
  scheduler.notifyFocus();
  assert.equal(checks, 0);
  await time.tick(1);
  scheduler.notifyFocus();
  await Promise.resolve();
  assert.equal(checks, 1);
  scheduler.dispose();
});

test("silent check errors are swallowed and still advance cooldown", async () => {
  const time = fakeClock();
  let attempts = 0;
  const scheduler = new UpdateCheckScheduler(async () => {
    attempts++;
    throw new Error("offline");
  }, time.clock);
  scheduler.setEnabled(true);
  await time.tick(INITIAL_CHECK_DELAY_MS);
  assert.equal(attempts, 1);
  scheduler.notifyFocus();
  assert.equal(attempts, 1);
  await time.tick(FOCUS_COOLDOWN_MS);
  scheduler.notifyFocus();
  await Promise.resolve();
  assert.equal(attempts, 2);
  scheduler.dispose();
});

test("semver comparison and skipped version logic re-enable prompts on strictly newer releases", () => {
  assert.equal(compareVersions("v0.1.42", "0.1.42"), 0);
  assert.ok(compareVersions("0.1.43", "0.1.42") > 0);
  assert.ok(compareVersions("0.1.42", "0.1.42-beta.1") > 0);

  assert.equal(isVersionSkipped("0.1.42", null), false);
  assert.equal(isVersionSkipped("0.1.42", "0.1.42"), true);
  assert.equal(isVersionSkipped("0.1.42", "0.1.43"), true);
  assert.equal(isVersionSkipped("0.1.43", "0.1.42"), false);
});

test("orthogonal state drives sidebar indicators, ready divergence, and menu toasts without checking noise", () => {
  const infoA = makeInfo("0.1.42", "0.1.42#a");
  const infoRepack = makeInfo("0.1.42", "0.1.42#b");
  const infoB = makeInfo("0.1.43", "0.1.43#a");
  const eligibility = { canInAppUpdate: true, reason: "writable", appPath: "/Applications/Agent Session Manager.app", message: null };
  const candA = { info: infoA, eligibility };
  const candRepack = { info: infoRepack, eligibility };
  const candB = { info: infoB, eligibility };

  assert.equal(sidebarUpdateIndicator(makeState({
    check: { id: 0, inFlight: true, source: "menu", checkedAt: null, outcome: { kind: "idle" } },
  }), null), null);
  assert.equal(sidebarUpdateIndicator(makeState({
    check: { id: 1, inFlight: false, source: "menu", checkedAt: 1000, outcome: { kind: "error", message: "offline", releaseUrl: infoA.releaseUrl } },
  }), null), null);

  const availableState = makeState({
    check: { id: 1, inFlight: false, source: "menu", checkedAt: 1000, outcome: { kind: "available" } },
    candidate: candA,
  });
  assert.equal(sidebarUpdateIndicator(availableState, "0.1.42"), null);
  assert.match(menuCheckToast(availableState, "0.1.42")?.msg ?? "", /已跳过提醒/);
  assert.equal(sidebarUpdateIndicator(availableState, "0.1.41")?.label, "发现新版本 v0.1.42");

  assert.equal(
    sidebarUpdateIndicator(makeState({
      candidate: candA,
      task: { kind: "downloading", taskId: 1, info: infoA, downloadedBytes: 50, totalBytes: 200 },
    }), "0.1.42")?.label,
    "正在下载更新 25%",
  );
  assert.equal(
    sidebarUpdateIndicator(makeState({
      candidate: candA,
      task: { kind: "error", stage: "download", info: infoA, message: "network error" },
    }), "0.1.42")?.kind,
    "error",
  );

  const offlineReady = makeState({
    check: { id: 2, inFlight: false, source: "menu", checkedAt: 2000, outcome: { kind: "error", message: "offline", releaseUrl: infoA.releaseUrl } },
    candidate: candA,
    task: { kind: "ready", info: infoA },
  });
  assert.equal(readyDivergence(offlineReady), "matched");
  assert.equal(sidebarUpdateIndicator(offlineReady, null)?.label, "安装并重启");
  assert.equal(menuCheckToast(offlineReady, null)?.error, true);
  assert.match(menuCheckToast(offlineReady, null)?.msg ?? "", /直接安装/);

  const repackState = makeState({
    check: { id: 3, inFlight: false, source: "menu", checkedAt: 3000, outcome: { kind: "available" } },
    candidate: candRepack,
    task: { kind: "ready", info: infoA },
  });
  assert.equal(readyDivergence(repackState), "repackaged");
  assert.equal(sidebarUpdateIndicator(repackState, null)?.label, "查看更新选项");

  const differentVersionState = makeState({
    check: { id: 4, inFlight: false, source: "menu", checkedAt: 4000, outcome: { kind: "available" } },
    candidate: candB,
    task: { kind: "ready", info: infoA },
  });
  assert.equal(readyDivergence(differentVersionState), "differentVersion");
  assert.equal(sidebarUpdateIndicator(differentVersionState, null)?.label, "查看更新选项");

  const noMatchState = makeState({
    check: { id: 5, inFlight: false, source: "menu", checkedAt: 5000, outcome: { kind: "upToDate" } },
    candidate: null,
    task: { kind: "ready", info: infoA },
  });
  assert.equal(readyDivergence(noMatchState), "noMatch");
  assert.equal(sidebarUpdateIndicator(noMatchState, null)?.label, "查看更新选项");
  assert.match(menuCheckToast(noMatchState, null)?.msg ?? "", /没有可用的新版本/);

  assert.equal(
    sidebarUpdateIndicator(makeState({
      task: { kind: "installedPendingRestart", info: infoA, message: "please reopen" },
    }), null)?.label,
    "重新打开 v0.1.42",
  );
});
