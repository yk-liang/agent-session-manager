import type { UpdateStatus } from "./types";

/** 应用启动后延后首次静默检查，避开冷启动会话目录扫描与用量同步高峰。 */
export const INITIAL_CHECK_DELAY_MS = 5_000;
/** 长驻运行时的定时静默复检间隔（6 小时）。 */
export const PERIODIC_CHECK_INTERVAL_MS = 6 * 60 * 60 * 1000;
/** 窗口切回前台触发静默复检的最小冷却时间（1 小时）。 */
export const FOCUS_COOLDOWN_MS = 60 * 60 * 1000;

export interface SchedulerClock {
  now: () => number;
  later: (callback: () => void, delayMs: number) => number;
  cancel: (id: number) => void;
}

const defaultClock: SchedulerClock = {
  now: () => Date.now(),
  later: (callback, delayMs) => window.setTimeout(callback, delayMs),
  cancel: id => window.clearTimeout(id),
};

/**
 * 比较两个标准 SemVer 版本号（忽略可选的 `v` 前缀及构建元数据）。
 * 返回正数表示 a > b，负数表示 a < b，0 表示相等。
 */
export function compareVersions(a: string, b: string): number {
  const parse = (raw: string) => {
    const clean = raw.trim().replace(/^v/i, "").split("+")[0] ?? "";
    const [core, pre = ""] = clean.split("-", 2);
    const parts = core.split(".").map(part => {
      const value = Number.parseInt(part, 10);
      return Number.isFinite(value) ? value : 0;
    });
    return {
      major: parts[0] ?? 0,
      minor: parts[1] ?? 0,
      patch: parts[2] ?? 0,
      pre,
    };
  };
  const left = parse(a);
  const right = parse(b);
  if (left.major !== right.major) return left.major - right.major;
  if (left.minor !== right.minor) return left.minor - right.minor;
  if (left.patch !== right.patch) return left.patch - right.patch;
  if (left.pre === right.pre) return 0;
  // 正式版高于同版本的预发布版。
  if (!left.pre) return 1;
  if (!right.pre) return -1;
  return left.pre.localeCompare(right.pre);
}

/** 仅当远端版本不高于已跳过版本时隐藏自动更新提示；发布更高版本后自动重新提醒。 */
export function isVersionSkipped(remoteVersion: string, skippedVersion: string | null): boolean {
  if (!skippedVersion || !skippedVersion.trim()) return false;
  return compareVersions(remoteVersion, skippedVersion) <= 0;
}

export interface SidebarUpdateIndicator {
  kind: "available" | "downloading" | "ready" | "installing" | "error";
  label: string;
  title: string;
  progressPercent: number | null;
}

/** 计算侧栏底部更新入口的展示状态；无更新、已跳过或纯检查出错时返回 null 保持界面安静。 */
export function sidebarUpdateIndicator(
  status: UpdateStatus,
  skippedVersion: string | null,
): SidebarUpdateIndicator | null {
  switch (status.phase) {
    case "available": {
      if (isVersionSkipped(status.info.version, skippedVersion)) return null;
      return {
        kind: "available",
        label: `发现新版本 v${status.info.version}`,
        title: `发现新版本 v${status.info.version}，点击查看更新说明`,
        progressPercent: null,
      };
    }
    case "downloading": {
      const percent = status.totalBytes && status.totalBytes > 0
        ? Math.min(100, Math.round((status.downloadedBytes / status.totalBytes) * 100))
        : null;
      return {
        kind: "downloading",
        label: percent !== null ? `正在下载更新 ${percent}%` : "正在下载更新…",
        title: `正在下载 v${status.info.version}${percent !== null ? `（${percent}%）` : ""}，点击查看进度`,
        progressPercent: percent,
      };
    }
    case "readyToInstall":
      return {
        kind: "ready",
        label: `重启以更新 v${status.info.version}`,
        title: `新版本 v${status.info.version} 已下载就绪，点击重启并安装`,
        progressPercent: 100,
      };
    case "installing":
      return {
        kind: "installing",
        label: "正在安装更新…",
        title: `正在安装新版本 v${status.info.version}`,
        progressPercent: null,
      };
    case "installedPendingRestart":
      return {
        kind: "ready",
        label: `重新打开以启用 v${status.info.version}`,
        title: status.message,
        progressPercent: 100,
      };
    case "error": {
      if (status.readyInfo) {
        return {
          kind: "ready",
          label: `重启以更新 v${status.readyInfo.version}`,
          title: `新版本 v${status.readyInfo.version} 已下载就绪，点击查看或直接安装`,
          progressPercent: 100,
        };
      }
      // 仅后台静默检查失败保持静默；用户主动发起后的下载、校验或安装失败保留可见入口供重试。
      if (status.stage !== "check") {
        return {
          kind: "error",
          label: "更新失败，点击查看",
          title: status.message,
          progressPercent: null,
        };
      }
      return null;
    }
    default:
      return null;
  }
}

/**
 * 静默更新检查调度器：
 * - 开启自动检查后延迟 5 秒执行首次检查；
 * - 之后每 6 小时定期检查一次；
 * - 窗口切回前台且距上次完成检查已满 1 小时时补查一次；
 * - 始终互斥，避免与进行中的手动或自动检查重叠。
 */
export class UpdateCheckScheduler {
  private readonly check: () => Promise<void>;
  private readonly clock: SchedulerClock;
  private enabled = false;
  private disposed = false;
  private inFlight = false;
  private initialDone = false;
  private lastCompletedAt: number | null = null;
  private timer: number | null = null;

  constructor(check: () => Promise<void>, clock: SchedulerClock = defaultClock) {
    this.check = check;
    this.clock = clock;
  }

  setEnabled(enabled: boolean) {
    if (this.disposed || this.enabled === enabled) return;
    this.enabled = enabled;
    if (!enabled) {
      this.clearTimer();
      return;
    }
    this.scheduleNext();
  }

  notifyFocus() {
    if (this.disposed || !this.enabled || this.inFlight || !this.initialDone) return;
    if (this.lastCompletedAt !== null && this.clock.now() - this.lastCompletedAt < FOCUS_COOLDOWN_MS) return;
    void this.runCheck();
  }

  recordManualCheckFinished() {
    if (this.disposed) return;
    this.initialDone = true;
    this.lastCompletedAt = this.clock.now();
    if (this.enabled && !this.inFlight) this.scheduleNext();
  }

  dispose() {
    this.disposed = true;
    this.enabled = false;
    this.clearTimer();
  }

  private clearTimer() {
    if (this.timer !== null) {
      this.clock.cancel(this.timer);
      this.timer = null;
    }
  }

  private scheduleNext() {
    this.clearTimer();
    if (this.disposed || !this.enabled || this.inFlight) return;
    let delay = INITIAL_CHECK_DELAY_MS;
    if (this.initialDone) {
      const elapsed = this.lastCompletedAt === null ? 0 : Math.max(0, this.clock.now() - this.lastCompletedAt);
      delay = Math.max(0, PERIODIC_CHECK_INTERVAL_MS - elapsed);
    }
    this.timer = this.clock.later(() => {
      this.timer = null;
      void this.runCheck();
    }, delay);
  }

  private async runCheck() {
    if (this.disposed || !this.enabled || this.inFlight) return;
    this.clearTimer();
    this.inFlight = true;
    try {
      await this.check();
    } catch {
      // 静默检查的异常由调用方按规则吞掉，但仍推进冷却时间避免失败风暴。
    } finally {
      this.inFlight = false;
      this.initialDone = true;
      this.lastCompletedAt = this.clock.now();
      if (!this.disposed && this.enabled) this.scheduleNext();
    }
  }
}
