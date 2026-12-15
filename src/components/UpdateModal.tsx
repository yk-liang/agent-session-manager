import { openUrl } from "@tauri-apps/plugin-opener";
import { ArrowUpCircle, ExternalLink } from "lucide-react";
import type { UpdateCandidate, UpdateInfo } from "../types";
import {
  compareVersions,
  formatPubDate,
  installStageText,
  isVersionSkipped,
  readyDivergence,
  RELEASES_LATEST_URL,
  SIGNING_HINT,
} from "../updateModel";
import type { AppUpdater } from "../useAppUpdater";
import MessageText from "./MessageText";
import Modal from "./Modal";
import Notice from "./Notice";
import UiIcon from "./UiIcon";
import UpdateProgress from "./UpdateProgress";

function ReadyReplaceActions({
  readyInfo,
  target,
  disabled,
  onInstallReady,
  onDownload,
  onOpenExternal,
}: {
  readyInfo: UpdateInfo;
  target: UpdateCandidate;
  disabled: boolean;
  onInstallReady: (artifactId: string) => void;
  onDownload: (artifactId: string, replaceReadyArtifactId: string) => void;
  onOpenExternal: (url: string) => void;
}) {
  const sameVersion = compareVersions(readyInfo.version, target.info.version) === 0;
  return (
    <>
      <button
        type="button"
        disabled={disabled}
        onClick={() => onInstallReady(readyInfo.artifactId)}
      >
        安装已下载的 v{readyInfo.version}
      </button>
      {target.eligibility.canInAppUpdate ? (
        <button
          type="button"
          className="primary"
          disabled={disabled}
          onClick={() => onDownload(target.info.artifactId, readyInfo.artifactId)}
        >
          {sameVersion ? "放弃旧包并下载新包" : `放弃旧包并下载 v${target.info.version}`}
        </button>
      ) : (
        <button
          type="button"
          className="primary button-with-icon"
          onClick={() => onOpenExternal(target.info.releaseUrl)}
        >
          <UiIcon icon={ExternalLink} size={14} />前往 GitHub 下载
        </button>
      )}
    </>
  );
}

function UpdateDetailsModal({
  candidate,
  updater,
  onOpenExternal,
}: {
  candidate: UpdateCandidate;
  updater: AppUpdater;
  onOpenExternal: (url: string) => void;
}) {
  const { status, skippedVersion } = updater;
  const { info, eligibility } = candidate;
  const pubDate = formatPubDate(info.pubDate);
  const liveCandidate = status.candidate;
  const liveMatchesViewed = liveCandidate !== null
    && liveCandidate.info.artifactId === info.artifactId;
  const readyInfo = status.task.kind === "ready" ? status.task.info : null;
  const matchedReady = readyInfo && readyInfo.artifactId === info.artifactId ? readyInfo : null;
  const otherReady = readyInfo && readyInfo.artifactId !== info.artifactId ? readyInfo : null;
  const downloadingViewed = status.task.kind === "downloading"
    && status.task.info.artifactId === info.artifactId;
  const downloadingOther = status.task.kind === "downloading"
    && status.task.info.artifactId !== info.artifactId;
  const skipped = isVersionSkipped(info.version, skippedVersion);
  const checkBusy = status.check.inFlight;

  return (
    <Modal
      title={<span className="update-modal-title"><UiIcon icon={ArrowUpCircle} size={16} />版本说明</span>}
      className="update-modal"
      onClose={updater.closeModal}
    >
      <div className="update-meta">
        <span className="update-version-badge">v{info.currentVersion} → v{info.version}</span>
        {pubDate && <span className="update-date">发布于 {pubDate}</span>}
        {skipped && <span className="status-tag">已跳过提醒</span>}
        <button
          type="button"
          className="button-with-icon btn-ghost btn-sm update-release-link"
          onClick={() => onOpenExternal(info.releaseUrl)}
        >
          <UiIcon icon={ExternalLink} size={12} />在 GitHub 查看
        </button>
      </div>

      {!liveMatchesViewed && (
        <Notice
          tone="info"
          className="update-notice"
          action={liveCandidate
            ? { label: `查看 v${liveCandidate.info.version}`, onClick: () => updater.openDetails(liveCandidate) }
            : undefined}
        >
          {liveCandidate
            ? compareVersions(liveCandidate.info.version, info.version) === 0
              ? `v${liveCandidate.info.version} 安装包已更新，当前显示的是先前版本说明。`
              : `最新信息已变为 v${liveCandidate.info.version}，当前仍保留你正在阅读的 v${info.version}。`
            : `最新检查未找到可升级的版本，当前仅保留 v${info.version} 说明供阅读。`}
        </Notice>
      )}

      {otherReady && (
        <Notice tone="warning" className="update-notice">
          本地已下载 v{otherReady.version}。继续下载会放弃旧包，也可直接安装已下载的版本。
        </Notice>
      )}

      <div className="update-notes" aria-label="更新说明">
        <MessageText
          text={info.notes.trim() || "本次发布未附带详细说明，可前往 GitHub 发布页查看变更记录。"}
          query=""
          markdown
        />
      </div>

      {!eligibility.canInAppUpdate && eligibility.message && (
        <Notice tone="warning" className="update-notice">{eligibility.message}</Notice>
      )}

      {eligibility.canInAppUpdate && (
        <div className="update-footnote">
          {eligibility.reason === "needsElevation" && eligibility.message ? `${eligibility.message} ` : ""}
          {SIGNING_HINT}
        </div>
      )}

      <div className="modal-actions update-actions">
        {!readyInfo && !skipped && (
          <button
            type="button"
            className="btn-ghost update-skip-btn"
            disabled={!liveMatchesViewed}
            onClick={() => updater.skipVersion(info.version)}
          >
            跳过此版本
          </button>
        )}
        <button type="button" onClick={updater.closeModal}>稍后</button>
        {matchedReady ? (
          <button
            type="button"
            className="primary"
            disabled={checkBusy}
            onClick={() => updater.installReady(matchedReady.artifactId)}
          >
            安装并重启
          </button>
        ) : otherReady ? (
          <ReadyReplaceActions
            readyInfo={otherReady}
            target={candidate}
            disabled={!liveMatchesViewed || checkBusy}
            onInstallReady={updater.installReady}
            onDownload={updater.startDownload}
            onOpenExternal={onOpenExternal}
          />
        ) : downloadingViewed ? (
          <button type="button" className="primary" disabled>正在后台下载…</button>
        ) : eligibility.canInAppUpdate ? (
          <button
            type="button"
            className="primary"
            disabled={!liveMatchesViewed || downloadingOther}
            onClick={() => updater.startDownload(info.artifactId)}
          >
            下载更新
          </button>
        ) : (
          <button
            type="button"
            className="primary button-with-icon"
            onClick={() => onOpenExternal(info.releaseUrl)}
          >
            <UiIcon icon={ExternalLink} size={14} />前往 GitHub 下载
          </button>
        )}
      </div>
    </Modal>
  );
}

function ReadyChoiceModal({
  readyInfo,
  updater,
  onOpenExternal,
}: {
  readyInfo: UpdateInfo;
  updater: AppUpdater;
  onOpenExternal: (url: string) => void;
}) {
  const { status } = updater;
  const { candidate, check } = status;
  const divergence = readyDivergence(status);
  const checkBusy = check.inFlight;

  if (divergence === "matched") {
    return (
      <Modal
        title={<span className="update-modal-title"><UiIcon icon={ArrowUpCircle} size={16} />更新已就绪</span>}
        className="update-modal"
        onClose={updater.closeModal}
      >
        <p className="modal-body">
          v<strong>{readyInfo.version}</strong> 已下载并完成校验，安装并重启后生效。
        </p>
        <div className="update-footnote">{SIGNING_HINT}</div>
        <div className="modal-actions">
          <button type="button" onClick={updater.closeModal}>稍后</button>
          <button
            type="button"
            className="primary"
            disabled={checkBusy}
            onClick={() => updater.installReady(readyInfo.artifactId)}
          >
            安装并重启
          </button>
        </div>
      </Modal>
    );
  }

  const summary = divergence === "noMatch"
    ? `最新检查没有发现可用的新版本，本地已下载的 v${readyInfo.version} 仍可安装或放弃。`
    : divergence === "repackaged"
      ? `v${readyInfo.version} 的安装包已变化，与本地已下载的旧包不同。`
      : candidate
        ? `本地已下载 v${readyInfo.version}，当前提供的版本为 v${candidate.info.version}。`
        : "";

  return (
    <Modal
      title={<span className="update-modal-title"><UiIcon icon={ArrowUpCircle} size={16} />选择更新方式</span>}
      className="update-modal"
      onClose={updater.closeModal}
    >
      <Notice tone="warning" className="update-notice">{summary}</Notice>
      <div className="modal-actions update-actions">
        {candidate ? (
          <button
            type="button"
            className="btn-ghost update-skip-btn"
            onClick={() => updater.openDetails(candidate)}
          >
            查看 v{candidate.info.version} 说明
          </button>
        ) : (
          <button
            type="button"
            className="button-with-icon btn-ghost update-skip-btn"
            onClick={() => onOpenExternal(RELEASES_LATEST_URL)}
          >
            <UiIcon icon={ExternalLink} size={14} />前往 GitHub 查看
          </button>
        )}
        <button type="button" onClick={updater.closeModal}>稍后</button>
        {divergence === "noMatch" ? (
          <>
            <button
              type="button"
              className="danger"
              disabled={checkBusy}
              onClick={() => updater.discardReady(readyInfo.artifactId)}
            >
              放弃已下载的安装包
            </button>
            <button
              type="button"
              disabled={checkBusy}
              onClick={() => updater.installReady(readyInfo.artifactId)}
            >
              安装已下载的 v{readyInfo.version}
            </button>
          </>
        ) : candidate ? (
          <ReadyReplaceActions
            readyInfo={readyInfo}
            target={candidate}
            disabled={checkBusy}
            onInstallReady={updater.installReady}
            onDownload={updater.startDownload}
            onOpenExternal={onOpenExternal}
          />
        ) : null}
      </div>
    </Modal>
  );
}

function TaskErrorModal({
  info,
  message,
  updater,
  onOpenExternal,
}: {
  info: UpdateInfo;
  message: string;
  updater: AppUpdater;
  onOpenExternal: (url: string) => void;
}) {
  const { candidate } = updater.status;
  const retryCandidate = candidate
    && candidate.info.artifactId === info.artifactId
    && candidate.eligibility.canInAppUpdate
    ? candidate
    : null;
  const otherCandidate = candidate
    && candidate.info.artifactId !== info.artifactId
    ? candidate
    : null;

  return (
    <Modal title="更新失败" className="update-modal" onClose={updater.closeModal}>
      <Notice tone="error" className="update-notice">{message}</Notice>
      <div className="modal-actions update-actions">
        <button
          type="button"
          className="button-with-icon btn-ghost update-skip-btn"
          onClick={() => onOpenExternal(info.releaseUrl)}
        >
          <UiIcon icon={ExternalLink} size={14} />前往 GitHub 下载
        </button>
        <button type="button" onClick={updater.closeModal}>稍后</button>
        {retryCandidate ? (
          <button
            type="button"
            className="primary"
            onClick={() => updater.startDownload(retryCandidate.info.artifactId)}
          >
            重试
          </button>
        ) : otherCandidate ? (
          <button
            type="button"
            className="primary"
            onClick={() => updater.openDetails(otherCandidate)}
          >
            查看 v{otherCandidate.info.version}
          </button>
        ) : (
          <button type="button" className="primary" onClick={updater.checkFromSettings}>重新检查</button>
        )}
      </div>
    </Modal>
  );
}

export default function UpdateModal({
  updater,
  onOpenError,
}: {
  updater: AppUpdater;
  onOpenError?: (message: string) => void;
}) {
  const { status, modal } = updater;
  if (!modal) return null;

  const openExternal = (url: string) => {
    void openUrl(url).catch(() => onOpenError?.("无法在浏览器中打开 GitHub 页面"));
  };

  if (status.task.kind === "installing") {
    return (
      <Modal title={`正在安装 v${status.task.info.version}`} className="update-modal" busy>
        <div className="update-progress-wrap" role="status" aria-live="polite">
          <div className="update-progress-track">
            <div className="update-progress-fill indeterminate" />
          </div>
          <div className="update-progress-meta">
            <span>{installStageText(status.task.stage)}</span>
          </div>
        </div>
      </Modal>
    );
  }

  if (modal.kind === "details") {
    return (
      <UpdateDetailsModal
        candidate={modal.candidate}
        updater={updater}
        onOpenExternal={openExternal}
      />
    );
  }

  const { task } = status;
  if (task.kind === "downloading") {
    return (
      <Modal title={`正在下载 v${task.info.version}`} className="update-modal" onClose={updater.closeModal}>
        <UpdateProgress downloadedBytes={task.downloadedBytes} totalBytes={task.totalBytes} />
        <div className="update-footnote">关闭弹窗后会在后台继续下载，完成后由你确认再安装。</div>
        <div className="modal-actions">
          <button type="button" onClick={() => updater.cancelDownload(task.taskId)}>取消下载</button>
          <button type="button" className="primary" onClick={updater.closeModal}>后台继续</button>
        </div>
      </Modal>
    );
  }

  if (task.kind === "ready") {
    return <ReadyChoiceModal readyInfo={task.info} updater={updater} onOpenExternal={openExternal} />;
  }

  if (task.kind === "installedPendingRestart") {
    return (
      <Modal
        title={<span className="update-modal-title"><UiIcon icon={ArrowUpCircle} size={16} />新版本已安装，待重新打开</span>}
        className="update-modal"
        onClose={updater.closeModal}
      >
        <Notice tone="warning" className="update-notice">{task.message}</Notice>
        <p className="modal-body">
          应用已替换为 <strong>v{task.info.version}</strong>，无需重新下载。
        </p>
        <div className="modal-actions">
          <button type="button" onClick={updater.quitInstalled}>退出应用</button>
          <button type="button" className="primary" onClick={updater.relaunchInstalled}>再次尝试重启</button>
        </div>
      </Modal>
    );
  }

  if (task.kind === "error") {
    return (
      <TaskErrorModal
        info={task.info}
        message={task.message}
        updater={updater}
        onOpenExternal={openExternal}
      />
    );
  }

  return null;
}
