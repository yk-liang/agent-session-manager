import { useId } from "react";
import { LoaderCircle } from "lucide-react";
import {
  formatCheckedTime,
  installStageText,
  isUpdateCheckBlocked,
  isVersionSkipped,
  readyDivergence,
} from "../updateModel";
import type { AppUpdater } from "../useAppUpdater";
import { useUiPreference } from "../useUiPreference";
import { CheckboxField } from "./Checkbox";
import UiIcon from "./UiIcon";
import UpdateProgress from "./UpdateProgress";

export default function SettingsUpdatesSection({ updater }: { updater: AppUpdater }) {
  const headingId = useId();
  const [updates, setUpdates] = useUiPreference("updates");
  const { status, skippedVersion } = updater;
  const { check, candidate, task } = status;
  const divergence = readyDivergence(status);
  const checkedTime = formatCheckedTime(check.checkedAt);
  const checkBlocked = check.inFlight || isUpdateCheckBlocked(task);

  let primaryLabel = "检查更新";
  let primaryClass = "btn-sm";
  let primaryDisabled = false;
  let onPrimary: () => void = updater.checkFromSettings;

  if (task.kind === "downloading") {
    primaryLabel = "取消下载";
    onPrimary = () => updater.cancelDownload(task.taskId);
  } else if (task.kind === "installing") {
    primaryLabel = "安装中…";
    primaryDisabled = true;
  } else if (task.kind === "installedPendingRestart") {
    primaryLabel = "查看重启选项";
    primaryClass = "btn-sm primary";
    onPrimary = updater.openTaskModal;
  } else if (task.kind === "error") {
    primaryLabel = "查看失败";
    onPrimary = updater.openTaskModal;
  } else if (task.kind === "ready") {
    primaryClass = "btn-sm primary";
    primaryDisabled = check.inFlight;
    if (divergence === "matched") {
      primaryLabel = "安装并重启";
      onPrimary = () => updater.installReady(task.info.artifactId);
    } else {
      primaryLabel = "查看选项";
      onPrimary = updater.openTaskModal;
    }
  } else if (check.inFlight) {
    primaryLabel = "检查中…";
    primaryDisabled = true;
  } else if (candidate) {
    primaryLabel = "查看更新";
    primaryClass = "btn-sm primary";
    onPrimary = () => updater.openDetails(candidate);
  }

  let statusText: string | null = null;
  let statusTone: "normal" | "error" | "warning" = "normal";

  if (task.kind === "downloading") {
    statusText = `正在下载 v${task.info.version}`;
  } else if (task.kind === "installing") {
    statusText = installStageText(task.stage);
  } else if (task.kind === "installedPendingRestart") {
    statusText = `v${task.info.version} 已替换，待重新打开`;
    statusTone = "warning";
  } else if (task.kind === "error") {
    statusText = task.message;
    statusTone = "error";
  } else if (task.kind === "ready") {
    if (check.inFlight) {
      statusText = `正在检查更新…（v${task.info.version} 已就绪）`;
    } else if (check.outcome.kind === "error") {
      statusText = divergence === "matched"
        ? `检查失败，v${task.info.version} 仍可直接安装`
        : divergence === "differentVersion" && candidate
          ? `检查失败（已下载 v${task.info.version}，当前提供 v${candidate.info.version}）`
          : divergence === "repackaged"
            ? `检查失败（v${task.info.version} 安装包已变化）`
            : `检查失败（暂无可用新版本，已下载 v${task.info.version} 仍可处理）`;
      statusTone = "error";
    } else if (divergence === "matched") {
      statusText = `v${task.info.version} 已就绪，重启后生效`;
    } else if (divergence === "differentVersion" && candidate) {
      statusText = `已下载 v${task.info.version}，当前提供 v${candidate.info.version}`;
      statusTone = "warning";
    } else if (divergence === "repackaged") {
      statusText = `v${task.info.version} 安装包已变化`;
      statusTone = "warning";
    } else {
      statusText = `暂无可用新版本，已下载的 v${task.info.version} 仍可处理`;
      statusTone = "warning";
    }
  } else if (check.inFlight) {
    statusText = "正在检查更新…";
  } else if (check.outcome.kind === "error") {
    statusText = check.outcome.message;
    statusTone = "error";
  } else if (candidate) {
    const skipped = isVersionSkipped(candidate.info.version, skippedVersion);
    statusText = `发现新版本 v${candidate.info.version}${skipped ? "（已跳过提醒）" : ""}`;
  } else if (check.outcome.kind === "upToDate") {
    statusText = "当前已是最新版本";
  }

  const showSecondaryRecheck = !checkBlocked
    && (task.kind === "ready" || task.kind === "error" || (task.kind === "idle" && candidate !== null));

  return (
    <section className="settings-section settings-updates" aria-labelledby={headingId}>
      <div className="settings-field">
        <div className="settings-update-heading">
          <h3 className="settings-section-title" id={headingId}>应用更新</h3>
          {status.currentVersion && <span className="settings-version">v{status.currentVersion}</span>}
        </div>
        <div className="settings-update-actions">
          {showSecondaryRecheck && (
            <button type="button" className="btn-ghost btn-sm" onClick={updater.checkFromSettings}>
              重新检查
            </button>
          )}
          <button type="button" className={primaryClass} disabled={primaryDisabled} onClick={onPrimary}>
            {primaryLabel}
          </button>
        </div>
      </div>

      {task.kind === "downloading" && (
        <UpdateProgress downloadedBytes={task.downloadedBytes} totalBytes={task.totalBytes} compact />
      )}

      {(statusText || checkedTime) && (
        <div
          className="settings-update-meta"
          data-tone={statusTone}
          role={statusTone === "error" ? "alert" : "status"}
          aria-live="polite"
        >
          {statusText && (
            <span className="settings-update-status-text">
              {check.inFlight && <UiIcon icon={LoaderCircle} size={14} className="spin" />}
              {statusText}
            </span>
          )}
          {checkedTime && <span className="settings-update-time">最近检查：{checkedTime}</span>}
        </div>
      )}

      <div className="settings-update-toggle">
        <CheckboxField
          label="自动检查更新"
          checked={updates.autoCheck}
          onChange={autoCheck => setUpdates(current => ({ ...current, autoCheck }))}
        />
      </div>
    </section>
  );
}
