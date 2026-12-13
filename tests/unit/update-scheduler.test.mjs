import test from "node:test";
import assert from "node:assert/strict";
import {
  compareVersions,
  FOCUS_COOLDOWN_MS,
  INITIAL_CHECK_DELAY_MS,
  isVersionSkipped,
  PERIODIC_CHECK_INTERVAL_MS,
  sidebarUpdateIndicator,
  UpdateCheckScheduler,
} from "../../src/updateScheduler.ts";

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

test("scheduler runs initial check after 5s, periodic check every 6h, and throttles focus checks to 1h", async () => {
  const time = fakeClock();
  let checks = 0;
  const scheduler = new UpdateCheckScheduler(async () => { checks++; }, time.clock);
  scheduler.setEnabled(true);

  // Focus before initial check must not jump ahead of the 5s startup delay.
  scheduler.notifyFocus();
  await time.tick(INITIAL_CHECK_DELAY_MS - 1);
  assert.equal(checks, 0);
  await time.tick(1);
  assert.equal(checks, 1);

  // Focus within 1h cooldown is ignored.
  await time.tick(FOCUS_COOLDOWN_MS - 1);
  scheduler.notifyFocus();
  assert.equal(checks, 1);

  // Focus after 1h cooldown triggers one check and resets periodic cadence.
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

test("sidebar update indicator reflects available, skipped, downloading, and ready states", () => {
  const info = {
    currentVersion: "0.1.41",
    version: "0.1.42",
    pubDate: null,
    notes: "",
    releaseUrl: "https://github.com/yk-liang/agent-session-manager/releases/tag/v0.1.42",
  };
  const eligibility = { canInAppUpdate: true, reason: "writable", appPath: "/Applications/Agent Session Manager.app", message: null };
  assert.equal(sidebarUpdateIndicator({ currentVersion: "0.1.41", phase: "idle" }, null), null);
  assert.equal(sidebarUpdateIndicator({ currentVersion: "0.1.41", phase: "available", info, eligibility }, "0.1.42"), null);
  assert.equal(sidebarUpdateIndicator({ currentVersion: "0.1.41", phase: "available", info, eligibility }, "0.1.41")?.label, "发现新版本 v0.1.42");
  assert.equal(
    sidebarUpdateIndicator({ currentVersion: "0.1.41", phase: "downloading", info, downloadedBytes: 50, totalBytes: 200 }, "0.1.42")?.label,
    "正在下载更新 25%",
  );
  assert.equal(
    sidebarUpdateIndicator({ currentVersion: "0.1.41", phase: "readyToInstall", info }, "0.1.42")?.kind,
    "ready",
  );
  assert.equal(
    sidebarUpdateIndicator({
      currentVersion: "0.1.41",
      phase: "error",
      manual: true,
      stage: "download",
      message: "network error",
      info,
      releaseUrl: info.releaseUrl,
      readyInfo: null,
    }, null)?.kind,
    "error",
  );
  assert.equal(
    sidebarUpdateIndicator({
      currentVersion: "0.1.41",
      phase: "error",
      manual: true,
      stage: "check",
      message: "offline",
      info: null,
      releaseUrl: info.releaseUrl,
      readyInfo: null,
    }, null),
    null,
  );
  assert.equal(
    sidebarUpdateIndicator({
      currentVersion: "0.1.41",
      phase: "error",
      manual: true,
      stage: "check",
      message: "offline",
      info: null,
      releaseUrl: info.releaseUrl,
      readyInfo: info,
    }, null)?.kind,
    "ready",
  );
  assert.equal(
    sidebarUpdateIndicator({
      currentVersion: "0.1.41",
      phase: "installedPendingRestart",
      info,
      message: "please reopen",
    }, null)?.label,
    "重新打开以启用 v0.1.42",
  );
});
