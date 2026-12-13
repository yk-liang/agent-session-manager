import { useCallback, useEffect, useEffectEvent, useMemo, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import * as api from "./api";
import type { ConfigActivity, UpdateStatus } from "./types";
import { sidebarUpdateIndicator, UpdateCheckScheduler } from "./updateScheduler";
import { useUiPreference } from "./useUiPreference";

const INITIAL_STATUS: UpdateStatus = { currentVersion: "", phase: "idle" };

function isValidStatus(value: unknown): value is UpdateStatus {
  return value !== null && typeof value === "object" && typeof (value as UpdateStatus).phase === "string";
}

interface Options {
  blockedBySessionAction: boolean;
  configActivity: ConfigActivity;
  protectConfig: (action: () => void, label: string) => void;
  showToast: (msg: string, error?: boolean) => void;
}

export function useAppUpdater({
  blockedBySessionAction,
  configActivity,
  protectConfig,
  showToast,
}: Options) {
  const [preference, setPreference] = useUiPreference("updates");
  const [status, setStatus] = useState<UpdateStatus>(INITIAL_STATUS);
  const [modalOpen, setModalOpen] = useState(false);

  const modalOpenRef = useRef(modalOpen);
  modalOpenRef.current = modalOpen;
  const statusRef = useRef(status);
  statusRef.current = status;
  const blockedRef = useRef(blockedBySessionAction);
  blockedRef.current = blockedBySessionAction;
  const configRef = useRef(configActivity);
  configRef.current = configActivity;

  // 仅在同一连续前台操作（弹窗全程未关闭）中沿用本次「放弃未保存修改」确认；
  // 一旦转后台、关闭弹窗、取消或安装受阻即清零，确保后续新编辑的草稿必然重新确认。
  const autoInstallRef = useRef(false);
  const discardDraftConfirmedRef = useRef(false);
  const lastSeqRef = useRef(-1);
  const checkAttemptRef = useRef(0);
  const schedulerRef = useRef<UpdateCheckScheduler | null>(null);

  const runInstall = useCallback((discardConfigDraft: boolean) => {
    if (blockedRef.current || configRef.current.busy) {
      discardDraftConfirmedRef.current = false;
      showToast("请等待当前操作完成后再安装更新。", true);
      return;
    }
    setModalOpen(true);
    void api.installAndRestartUpdate(discardConfigDraft).catch(error => {
      discardDraftConfirmedRef.current = false;
      showToast(String(error), true);
    });
  }, [showToast]);

  const applyBackendStatus = useEffectEvent((next: UpdateStatus) => {
    // 后端快照携带单调递增序号 seq；拒绝乱序或迟到的旧命令响应倒灌覆盖更新状态。
    if (typeof next.seq === "number") {
      if (next.seq <= lastSeqRef.current) return;
      lastSeqRef.current = next.seq;
    }
    const previousPhase = statusRef.current.phase;
    statusRef.current = next;
    setStatus(next);

    if (previousPhase === "downloading" && next.phase === "readyToInstall") {
      const canAutoInstall = autoInstallRef.current
        && modalOpenRef.current
        && !blockedRef.current
        && !configRef.current.busy
        && (!configRef.current.dirty || discardDraftConfirmedRef.current);
      const discardConfirmed = discardDraftConfirmedRef.current;
      autoInstallRef.current = false;
      discardDraftConfirmedRef.current = false;
      if (canAutoInstall) {
        runInstall(discardConfirmed);
      } else if (!modalOpenRef.current) {
        showToast(`新版本 v${next.info.version} 已下载就绪，点击侧栏更新图标即可重启安装。`);
      }
      return;
    }

    if (previousPhase === "downloading" && next.phase === "error") {
      autoInstallRef.current = false;
      discardDraftConfirmedRef.current = false;
      if (!modalOpenRef.current) {
        showToast("更新下载失败，点击侧栏更新图标查看详情或重试。", true);
      }
      return;
    }

    if (next.phase !== "downloading" && next.phase !== "installing") {
      autoInstallRef.current = false;
      discardDraftConfirmedRef.current = false;
    }
  });

  const performCheck = useCallback(async (manual: boolean) => {
    if (!isTauri()) return;
    const attempt = ++checkAttemptRef.current;
    const startSeq = lastSeqRef.current;
    if (manual) setModalOpen(true);
    try {
      const result = await api.checkForUpdate(manual);
      if (isValidStatus(result)) applyBackendStatus(result);
    } catch (error) {
      // 仅当本次检查仍是最新请求且尚未收到更新的终态快照时，才展示 IPC 异常错误，防止迟到拒绝覆盖最新状态。
      const isStale = attempt !== checkAttemptRef.current
        || (lastSeqRef.current > startSeq && statusRef.current.phase !== "checking");
      if (manual && !isStale) {
        setStatus(current => ({
          currentVersion: current.currentVersion,
          phase: "error",
          manual: true,
          stage: "check",
          message: String(error),
          info: null,
          releaseUrl: "https://github.com/yk-liang/agent-session-manager/releases/latest",
          readyInfo: current.phase === "readyToInstall"
            ? current.info
            : current.phase === "error"
              ? current.readyInfo
              : null,
        }));
      }
    } finally {
      if (manual) schedulerRef.current?.recordManualCheckFinished();
    }
  }, []);

  /** 菜单栏「检查更新…」与设置弹窗「立即检查更新」共享同一入口语义。 */
  const requestManualCheck = useCallback(() => {
    if (blockedRef.current || configRef.current.busy) {
      showToast("请等待当前操作完成后再检查更新。", true);
      return;
    }
    const phase = statusRef.current.phase;
    if (phase === "downloading" || phase === "installing" || phase === "installedPendingRestart") {
      setModalOpen(true);
      return;
    }
    void performCheck(true);
  }, [performCheck, showToast]);

  const handleMenuCheckRequest = useEffectEvent(() => {
    requestManualCheck();
  });

  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    void api.getUpdateState().then(result => {
      if (active && isValidStatus(result)) applyBackendStatus(result);
    }).catch(() => {});

    const stateListener = listen<UpdateStatus>("app-update-state", event => {
      if (active && isValidStatus(event.payload)) applyBackendStatus(event.payload);
    });
    const menuListener = listen("app-update-check-requested", () => {
      if (active) handleMenuCheckRequest();
    });
    const focusListener = listen<boolean>("session-window-focus", event => {
      if (active && event.payload) schedulerRef.current?.notifyFocus();
    });

    const scheduler = new UpdateCheckScheduler(() => performCheck(false));
    schedulerRef.current = scheduler;
    return () => {
      active = false;
      scheduler.dispose();
      schedulerRef.current = null;
      void stateListener.then(off => off()).catch(() => {});
      void menuListener.then(off => off()).catch(() => {});
      void focusListener.then(off => off()).catch(() => {});
    };
  }, [performCheck]);

  useEffect(() => {
    schedulerRef.current?.setEnabled(preference.autoCheck);
  }, [preference.autoCheck]);

  const startDownload = useCallback((confirmedDiscardDraft: boolean) => {
    if (blockedRef.current || configRef.current.busy) {
      discardDraftConfirmedRef.current = false;
      showToast("请等待当前操作完成后再更新。", true);
      return;
    }
    discardDraftConfirmedRef.current = confirmedDiscardDraft;
    autoInstallRef.current = true;
    setModalOpen(true);
    void api.downloadUpdate().then(result => {
      if (isValidStatus(result)) applyBackendStatus(result);
    }).catch(error => {
      autoInstallRef.current = false;
      discardDraftConfirmedRef.current = false;
      showToast(String(error), true);
    });
  }, [showToast]);

  const requestStartUpdate = useCallback(() => {
    if (blockedRef.current || configRef.current.busy) {
      showToast("请等待当前操作完成后再更新。", true);
      return;
    }
    if (configRef.current.dirty) {
      // 先收起更新弹窗，避免与「放弃未保存修改」确认弹窗重叠。
      setModalOpen(false);
      protectConfig(() => startDownload(true), "更新应用");
      return;
    }
    startDownload(false);
  }, [protectConfig, showToast, startDownload]);

  const requestInstallReady = useCallback(() => {
    if (blockedRef.current || configRef.current.busy) {
      showToast("请等待当前操作完成后再安装更新。", true);
      return;
    }
    // 手动触发「重启并安装」时，只要当前仍存在未保存草稿，必须重新确认（不复用此前确认许可）。
    if (configRef.current.dirty) {
      setModalOpen(false);
      protectConfig(() => runInstall(true), "安装更新并重启");
      return;
    }
    runInstall(false);
  }, [protectConfig, runInstall, showToast]);

  const runRelaunch = useCallback((quitOnly: boolean, discardConfigDraft: boolean) => {
    if (blockedRef.current || configRef.current.busy) {
      showToast("请等待当前操作完成后再重启或退出应用。", true);
      return;
    }
    void api.relaunchInstalledUpdate(quitOnly, discardConfigDraft).catch(error => {
      showToast(String(error), true);
    });
  }, [showToast]);

  const relaunchInstalled = useCallback((quitOnly = false) => {
    if (blockedRef.current || configRef.current.busy) {
      showToast("请等待当前操作完成后再重启或退出应用。", true);
      return;
    }
    // 重启失败收起弹窗后用户可能又编辑了新草稿；无论再次重启还是退出，均必须遵守未保存草稿保护。
    if (configRef.current.dirty) {
      setModalOpen(false);
      protectConfig(() => runRelaunch(quitOnly, true), quitOnly ? "退出应用" : "重启应用");
      return;
    }
    runRelaunch(quitOnly, false);
  }, [protectConfig, runRelaunch, showToast]);

  const cancelDownload = useCallback(() => {
    autoInstallRef.current = false;
    discardDraftConfirmedRef.current = false;
    void api.cancelUpdateDownload().then(result => {
      if (isValidStatus(result)) applyBackendStatus(result);
    }).catch(error => showToast(String(error), true));
  }, [showToast]);

  const closeModal = useCallback(() => {
    if (statusRef.current.phase === "installing") return;
    // 离开或收起更新弹窗后立即清除自动安装与旧草稿放弃许可，
    // 防止用户后台继续编辑出新草稿后被静默丢弃。
    autoInstallRef.current = false;
    discardDraftConfirmedRef.current = false;
    setModalOpen(false);
  }, []);

  const skipVersion = useCallback((version: string) => {
    setPreference(current => ({ ...current, skippedVersion: version }));
    setModalOpen(false);
  }, [setPreference]);

  const retry = useCallback(() => {
    const current = statusRef.current;
    if (current.phase === "error" && current.stage !== "check" && current.info) {
      requestStartUpdate();
      return;
    }
    requestManualCheck();
  }, [requestManualCheck, requestStartUpdate]);

  const indicator = useMemo(
    () => sidebarUpdateIndicator(status, preference.skippedVersion),
    [status, preference.skippedVersion],
  );

  const sidebarAction = useMemo(
    () => indicator ? {
      kind: indicator.kind,
      label: indicator.label,
      title: indicator.title,
      onOpen: () => setModalOpen(true),
    } : undefined,
    [indicator],
  );

  return {
    status,
    currentVersion: status.currentVersion,
    modalOpen,
    installing: status.phase === "installing",
    sidebarAction,
    checkNow: requestManualCheck,
    openModal: () => setModalOpen(true),
    closeModal,
    startUpdate: requestStartUpdate,
    installReady: requestInstallReady,
    relaunchInstalled: () => relaunchInstalled(false),
    quitInstalled: () => relaunchInstalled(true),
    cancelDownload,
    skipVersion,
    retry,
  };
}
