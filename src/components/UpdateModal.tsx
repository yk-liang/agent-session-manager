import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowUpCircle, ExternalLink } from "lucide-react";
import type { UpdateStatus } from "../types";
import MessageText from "./MessageText";
import Modal from "./Modal";
import Notice from "./Notice";
import UiIcon from "./UiIcon";

interface Props {
  status: UpdateStatus;
  onClose: () => void;
  onCheckNow: () => void;
  onStartUpdate: () => void;
  onInstallReady: () => void;
  onRelaunchInstalled: () => void;
  onQuitInstalled: () => void;
  onCancelDownload: () => void;
  onSkipVersion: (version: string) => void;
  onRetry: () => void;
  onOpenError?: (message: string) => void;
}

const RELEASES_LATEST_URL = "https://github.com/yk-liang/agent-session-manager/releases/latest";

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes < 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  const kib = bytes / 1024;
  if (kib < 1024) return `${kib.toFixed(1)} KB`;
  const mib = kib / 1024;
  return `${mib.toFixed(1)} MB`;
}

function formatPubDate(raw: string | null): string | null {
  if (!raw) return null;
  const parsed = new Date(raw);
  if (Number.isNaN(parsed.getTime())) return null;
  return new Intl.DateTimeFormat("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).format(parsed);
}

function installStageText(stage: "verifying" | "replacing" | "restarting"): string {
  switch (stage) {
    case "verifying":
      return "正在校验应用签名与完整性…";
    case "replacing":
      return "正在替换本地应用，请勿关闭窗口…";
    case "restarting":
      return "更新完成，正在重启应用…";
  }
}

export default function UpdateModal({
  status,
  onClose,
  onCheckNow,
  onStartUpdate,
  onInstallReady,
  onRelaunchInstalled,
  onQuitInstalled,
  onCancelDownload,
  onSkipVersion,
  onRetry,
  onOpenError,
}: Props) {
  const openExternal = (url: string) => {
    void openUrl(url).catch(() => onOpenError?.("无法在浏览器中打开 GitHub 页面"));
  };

  if (status.phase === "idle") {
    return (
      <Modal title="检查更新" className="update-modal" onClose={onClose}>
        <p className="modal-body" role="status">
          当前版本{status.currentVersion ? ` v${status.currentVersion}` : ""}，尚未发现新的正式版。
        </p>
        <div className="modal-actions">
          <button type="button" onClick={onClose}>关闭</button>
          <button type="button" className="primary" onClick={onCheckNow}>立即检查更新</button>
        </div>
      </Modal>
    );
  }

  if (status.phase === "checking") {
    return (
      <Modal title="检查更新" className="update-modal" onClose={onClose}>
        <p className="modal-body" role="status">正在连接 GitHub 检查最新正式版…</p>
        <div className="modal-actions">
          <button type="button" onClick={onClose}>关闭</button>
        </div>
      </Modal>
    );
  }

  if (status.phase === "upToDate") {
    return (
      <Modal title="检查更新" className="update-modal" onClose={onClose}>
        <p className="modal-body" role="status">
          当前已是最新版本{status.currentVersion ? `（v${status.currentVersion}）` : ""}。
        </p>
        <div className="modal-actions">
          <button type="button" className="button-with-icon btn-ghost" onClick={() => openExternal(RELEASES_LATEST_URL)}>
            <UiIcon icon={ExternalLink} size={14} />查看 GitHub 发布页
          </button>
          <button type="button" className="primary" onClick={onClose}>好</button>
        </div>
      </Modal>
    );
  }

  if (status.phase === "available") {
    const { info, eligibility } = status;
    const pubDate = formatPubDate(info.pubDate);
    return (
      <Modal
        title={<span className="update-modal-title"><UiIcon icon={ArrowUpCircle} size={16} />发现新版本</span>}
        className="update-modal"
        onClose={onClose}
      >
        <div className="update-meta">
          <span className="update-version-badge">v{info.currentVersion} → v{info.version}</span>
          {pubDate && <span className="update-date">发布于 {pubDate}</span>}
          <button
            type="button"
            className="button-with-icon btn-ghost btn-sm update-release-link"
            onClick={() => openExternal(info.releaseUrl)}
          >
            <UiIcon icon={ExternalLink} size={12} />在 GitHub 查看
          </button>
        </div>

        <div className="update-notes" aria-label="更新说明">
          <MessageText text={info.notes.trim() || "本次发布未附带详细说明，可前往 GitHub 发布页查看变更记录。"} query="" markdown />
        </div>

        {!eligibility.canInAppUpdate && eligibility.message && (
          <Notice tone="warning" className="update-notice">{eligibility.message}</Notice>
        )}

        {eligibility.canInAppUpdate && (
          <div className="update-footnote">
            {eligibility.reason === "needsElevation" && eligibility.message ? `${eligibility.message} ` : ""}
            当前版本采用本地签名，更新重启后如系统权限或本机安全软件提示，请按引导重新允许。
          </div>
        )}

        <div className="modal-actions update-actions">
          <button type="button" className="btn-ghost update-skip-btn" onClick={() => onSkipVersion(info.version)}>
            跳过此版本
          </button>
          <button type="button" onClick={onClose}>稍后提醒</button>
          {eligibility.canInAppUpdate ? (
            <button type="button" className="primary" onClick={onStartUpdate}>立即更新并重启</button>
          ) : (
            <button type="button" className="primary button-with-icon" onClick={() => openExternal(info.releaseUrl)}>
              <UiIcon icon={ExternalLink} size={14} />前往 GitHub 手动下载
            </button>
          )}
        </div>
      </Modal>
    );
  }

  if (status.phase === "downloading") {
    const { info, downloadedBytes, totalBytes } = status;
    const percent = totalBytes && totalBytes > 0
      ? Math.min(100, Math.round((downloadedBytes / totalBytes) * 100))
      : null;
    return (
      <Modal title={`正在下载 v${info.version}`} className="update-modal" onClose={onClose}>
        <div className="update-progress-wrap" role="status" aria-live="polite">
          <div className="update-progress-track" role="progressbar" aria-valuemin={0} aria-valuemax={100}
            aria-valuenow={percent ?? undefined}>
            <div
              className={`update-progress-fill${percent === null ? " indeterminate" : ""}`}
              style={percent !== null ? { width: `${percent}%` } : undefined}
            />
          </div>
          <div className="update-progress-meta">
            <span>
              {totalBytes && totalBytes > 0
                ? `${formatBytes(downloadedBytes)} / ${formatBytes(totalBytes)}`
                : `已下载 ${formatBytes(downloadedBytes)}`}
            </span>
            {percent !== null && <span>{percent}%</span>}
          </div>
        </div>
        <div className="update-footnote">收起弹窗后将在后台继续下载；下载完成后不会自动打断，待你点击重启时再安装。</div>
        <div className="modal-actions">
          <button type="button" onClick={onCancelDownload}>取消下载</button>
          <button type="button" className="primary" onClick={onClose}>后台下载</button>
        </div>
      </Modal>
    );
  }

  if (status.phase === "readyToInstall") {
    const { info } = status;
    return (
      <Modal
        title={<span className="update-modal-title"><UiIcon icon={ArrowUpCircle} size={16} />更新已下载就绪</span>}
        className="update-modal"
        onClose={onClose}
      >
        <p className="modal-body">
          新版本 <strong>v{info.version}</strong> 已下载并完成签名校验，重启应用后即可完成替换并生效。
        </p>
        <div className="update-footnote">
          当前版本采用本地签名，更新重启后如系统权限或本机安全软件提示，请按引导重新允许。
        </div>
        <div className="modal-actions">
          <button type="button" onClick={onClose}>稍后</button>
          <button type="button" className="primary" onClick={onInstallReady}>重启并安装</button>
        </div>
      </Modal>
    );
  }

  if (status.phase === "installing") {
    return (
      <Modal title={`正在安装 v${status.info.version}`} className="update-modal" busy>
        <div className="update-progress-wrap" role="status" aria-live="polite">
          <div className="update-progress-track">
            <div className="update-progress-fill indeterminate" />
          </div>
          <div className="update-progress-meta">
            <span>{installStageText(status.stage)}</span>
          </div>
        </div>
      </Modal>
    );
  }

  if (status.phase === "installedPendingRestart") {
    return (
      <Modal
        title={<span className="update-modal-title"><UiIcon icon={ArrowUpCircle} size={16} />新版本已安装，待重新打开</span>}
        className="update-modal"
        onClose={onClose}
      >
        <Notice tone="warning" className="update-notice">{status.message}</Notice>
        <p className="modal-body">
          磁盘上的应用已替换为 <strong>v{status.info.version}</strong>，无需重新下载。
        </p>
        <div className="modal-actions">
          <button type="button" onClick={onQuitInstalled}>退出应用</button>
          <button type="button" className="primary" onClick={onRelaunchInstalled}>再次尝试重启</button>
        </div>
      </Modal>
    );
  }

  // status.phase === "error"
  return (
    <Modal title="更新失败" className="update-modal" onClose={onClose}>
      <Notice tone="error" className="update-notice">{status.message}</Notice>
      {status.readyInfo && (
        <p className="modal-body">
          本地仍保留已通过验签的 <strong>v{status.readyInfo.version}</strong> 安装包，可直接离线安装。
        </p>
      )}
      <div className="modal-actions">
        <button type="button" className="button-with-icon btn-ghost" onClick={() => openExternal(status.releaseUrl)}>
          <UiIcon icon={ExternalLink} size={14} />前往 GitHub 手动下载
        </button>
        <button type="button" onClick={onClose}>关闭</button>
        {status.readyInfo ? (
          <>
            <button type="button" onClick={onRetry}>重试检查</button>
            <button type="button" className="primary" onClick={onInstallReady}>
              安装已下载的 v{status.readyInfo.version}
            </button>
          </>
        ) : (
          <button type="button" className="primary" onClick={onRetry}>重试</button>
        )}
      </div>
    </Modal>
  );
}
