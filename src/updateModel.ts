import type { UpdateInstallStage, UpdateState, UpdateTask } from "./types";

export const RELEASES_LATEST_URL =
  "https://github.com/yk-liang/agent-session-manager/releases/latest";

export const SIGNING_HINT = "更新重启后如系统权限提示，请重新允许。";

export const INITIAL_UPDATE_STATE: UpdateState = {
  seq: -1,
  currentVersion: "",
  check: {
    id: 0,
    inFlight: false,
    source: null,
    checkedAt: null,
    outcome: { kind: "idle" },
  },
  candidate: null,
  task: { kind: "idle" },
};

export function isValidUpdateState(value: unknown): value is UpdateState {
  if (value === null || typeof value !== "object") return false;
  const state = value as Partial<UpdateState>;
  return typeof state.seq === "number"
    && typeof state.currentVersion === "string"
    && state.check !== null && typeof state.check === "object"
    && state.task !== null && typeof state.task === "object";
}

export function compareVersions(a: string, b: string): number {
  const parse = (raw: string) => {
    const clean = raw.trim().replace(/^v/i, "").split("+")[0] ?? "";
    const [core, pre = ""] = clean.split("-", 2);
    const parts = core.split(".").map(part => {
      const value = Number.parseInt(part, 10);
      return Number.isFinite(value) ? value : 0;
    });
    return { major: parts[0] ?? 0, minor: parts[1] ?? 0, patch: parts[2] ?? 0, pre };
  };
  const left = parse(a);
  const right = parse(b);
  if (left.major !== right.major) return left.major - right.major;
  if (left.minor !== right.minor) return left.minor - right.minor;
  if (left.patch !== right.patch) return left.patch - right.patch;
  if (left.pre === right.pre) return 0;
  if (!left.pre) return 1;
  if (!right.pre) return -1;
  return left.pre.localeCompare(right.pre);
}

export function isVersionSkipped(remoteVersion: string, skippedVersion: string | null): boolean {
  if (!skippedVersion || !skippedVersion.trim()) return false;
  return compareVersions(remoteVersion, skippedVersion) <= 0;
}

export type ReadyDivergence = "matched" | "differentVersion" | "repackaged" | "noMatch";

export function readyDivergence(state: UpdateState): ReadyDivergence | null {
  if (state.task.kind !== "ready") return null;
  if (!state.candidate) return "noMatch";
  if (state.candidate.info.artifactId === state.task.info.artifactId) return "matched";
  if (compareVersions(state.candidate.info.version, state.task.info.version) === 0) {
    return "repackaged";
  }
  return "differentVersion";
}

export function isUpdateCheckBlocked(task: UpdateTask): boolean {
  return task.kind === "downloading"
    || task.kind === "installing"
    || task.kind === "installedPendingRestart";
}

export function isAutoCheckPaused(task: UpdateTask): boolean {
  return isUpdateCheckBlocked(task) || task.kind === "ready";
}

export function downloadPercent(downloadedBytes: number, totalBytes: number | null): number | null {
  if (!totalBytes || totalBytes <= 0) return null;
  return Math.min(100, Math.round((downloadedBytes / totalBytes) * 100));
}

export interface SidebarUpdateIndicator {
  kind: "available" | "downloading" | "ready" | "installing" | "error";
  label: string;
  title: string;
}

export function sidebarUpdateIndicator(
  state: UpdateState,
  skippedVersion: string | null,
): SidebarUpdateIndicator | null {
  switch (state.task.kind) {
    case "installing":
      return {
        kind: "installing",
        label: "正在安装更新…",
        title: `正在安装 v${state.task.info.version}`,
      };
    case "installedPendingRestart":
      return {
        kind: "ready",
        label: `重新打开 v${state.task.info.version}`,
        title: state.task.message,
      };
    case "downloading": {
      const percent = downloadPercent(state.task.downloadedBytes, state.task.totalBytes);
      return {
        kind: "downloading",
        label: percent !== null ? `正在下载更新 ${percent}%` : "正在下载更新…",
        title: `正在下载 v${state.task.info.version}${percent !== null ? `（${percent}%）` : ""}，点击查看或取消`,
      };
    }
    case "ready": {
      const divergence = readyDivergence(state);
      if (divergence === "matched") {
        return {
          kind: "ready",
          label: "安装并重启",
          title: `v${state.task.info.version} 已就绪，点击安装并重启`,
        };
      }
      return {
        kind: "ready",
        label: "查看更新选项",
        title: divergence === "differentVersion" && state.candidate
          ? `已下载 v${state.task.info.version}，当前发布为 v${state.candidate.info.version}`
          : divergence === "repackaged"
            ? `v${state.task.info.version} 的安装包已更新，点击选择操作`
            : `当前没有可用的新版本，已下载的 v${state.task.info.version} 仍可处理`,
      };
    }
    case "error":
      return {
        kind: "error",
        label: "更新失败，点击查看",
        title: state.task.message,
      };
    case "idle": {
      if (!state.candidate || isVersionSkipped(state.candidate.info.version, skippedVersion)) {
        return null;
      }
      return {
        kind: "available",
        label: `发现新版本 v${state.candidate.info.version}`,
        title: `发现新版本 v${state.candidate.info.version}，点击查看更新说明`,
      };
    }
  }
}

export function menuCheckToast(
  state: UpdateState,
  skippedVersion: string | null,
): { msg: string; error: boolean } | null {
  const { outcome } = state.check;
  const divergence = readyDivergence(state);

  if (outcome.kind === "error") {
    if (state.task.kind === "ready") {
      return {
        msg: `检查更新失败，已下载的 v${state.task.info.version} 仍可直接安装。`,
        error: true,
      };
    }
    return { msg: outcome.message, error: true };
  }

  if (outcome.kind === "upToDate") {
    if (state.task.kind === "ready") {
      return {
        msg: `当前没有可用的新版本，已下载的 v${state.task.info.version} 仍可处理。`,
        error: false,
      };
    }
    return {
      msg: state.currentVersion
        ? `当前已是最新版本（v${state.currentVersion}）`
        : "当前已是最新版本",
      error: false,
    };
  }

  if (outcome.kind === "available" && state.candidate) {
    if (state.task.kind === "ready") {
      if (divergence === "matched") {
        return { msg: `v${state.task.info.version} 已就绪，可随时安装并重启。`, error: false };
      }
      if (divergence === "differentVersion") {
        return {
          msg: `当前发布版本为 v${state.candidate.info.version}（本地已下载 v${state.task.info.version}），可在侧栏选择操作。`,
          error: false,
        };
      }
      return {
        msg: `v${state.task.info.version} 安装包已变化，可在侧栏选择操作。`,
        error: false,
      };
    }

    if (isVersionSkipped(state.candidate.info.version, skippedVersion)) {
      return {
        msg: `发现新版本 v${state.candidate.info.version}（已跳过提醒），可在设置中查看。`,
        error: false,
      };
    }
    return {
      msg: `发现新版本 v${state.candidate.info.version}，点击侧栏查看详情。`,
      error: false,
    };
  }

  return null;
}

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  const kib = bytes / 1024;
  if (kib < 1024) return `${kib.toFixed(1)} KB`;
  return `${(kib / 1024).toFixed(1)} MB`;
}

export function formatPubDate(raw: string | null): string | null {
  if (!raw) return null;
  const parsed = new Date(raw);
  if (Number.isNaN(parsed.getTime())) return null;
  return new Intl.DateTimeFormat("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).format(parsed);
}

export function formatCheckedTime(checkedAt: number | null, now = Date.now()): string | null {
  if (checkedAt === null || !Number.isFinite(checkedAt)) return null;
  const date = new Date(checkedAt);
  const current = new Date(now);
  const sameDay = date.getFullYear() === current.getFullYear()
    && date.getMonth() === current.getMonth()
    && date.getDate() === current.getDate();
  return new Intl.DateTimeFormat(
    "zh-CN",
    sameDay
      ? { hour: "2-digit", minute: "2-digit", hour12: false }
      : { month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", hour12: false },
  ).format(date);
}

export function installStageText(stage: UpdateInstallStage): string {
  switch (stage) {
    case "verifying":
      return "正在校验应用签名与完整性…";
    case "replacing":
      return "正在替换本地应用，请勿关闭窗口…";
    case "restarting":
      return "更新完成，正在重启应用…";
  }
}
