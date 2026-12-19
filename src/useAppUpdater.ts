import { useCallback, useEffect, useEffectEvent, useMemo, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import * as api from "./api";
import type { ConfigActivity, UpdateCandidate, UpdateCheckSource, UpdateState } from "./types";
import {
  INITIAL_UPDATE_STATE,
  isAutoCheckPaused,
  isUpdateCheckBlocked,
  isValidUpdateState,
  menuCheckToast,
  readyDivergence,
  RELEASES_LATEST_URL,
  sidebarUpdateIndicator,
} from "./updateModel";
import { UpdateCheckScheduler } from "./updateScheduler";
import { useDelayedBusy } from "./useDelayedBusy";
import { useUiPreference } from "./useUiPreference";

export type UpdateModalView =
  | { kind: "details"; candidate: UpdateCandidate }
  | { kind: "task" };

interface Options {
  blockedBySessionAction: boolean;
  configActivity: ConfigActivity;
  settingsOpen: boolean;
  closeSettings: () => void;
  protectConfig: (action: () => void, label: string) => void;
  showToast: (msg: string, error?: boolean) => void;
}

const hasAnyModal = () => Boolean(document.querySelector('[aria-modal="true"]'));
const hasForeignModal = () =>
  Boolean(document.querySelector('[aria-modal="true"]:not(.settings-modal):not(.update-modal)'));

export function useAppUpdater({
  blockedBySessionAction,
  configActivity,
  settingsOpen,
  closeSettings,
  protectConfig,
  showToast,
}: Options) {
  const [preference, setPreference] = useUiPreference("updates");
  const [status, setStatus] = useState<UpdateState>(INITIAL_UPDATE_STATE);
  const [modal, setModal] = useState<UpdateModalView | null>(null);
  const [windowFocused, setWindowFocused] = useState(
    () => typeof document === "undefined"
      || (document.visibilityState !== "hidden" && document.hasFocus()),
  );

  const activeModal: UpdateModalView | null = status.task.kind === "installing"
    ? { kind: "task" }
    : modal;

  const live = useRef({
    status,
    modal: activeModal,
    settingsOpen,
    blocked: blockedBySessionAction,
    config: configActivity,
    skippedVersion: preference.skippedVersion,
    windowFocused,
  });
  live.current = {
    status,
    modal: activeModal,
    settingsOpen,
    blocked: blockedBySessionAction,
    config: configActivity,
    skippedVersion: preference.skippedVersion,
    windowFocused,
  };

  const lastSeqRef = useRef(-1);
  const lastHandledCheckIdRef = useRef(0);
  const checkAttemptRef = useRef(0);
  const schedulerRef = useRef<UpdateCheckScheduler | null>(null);

  const menuCheckInFlight = status.check.inFlight && status.check.source === "menu";
  const delayedMenuCheck = useDelayedBusy(menuCheckInFlight, 1000, 0);
  const [hasModalOverlay, setHasModalOverlay] = useState(false);

  useEffect(() => {
    if (!delayedMenuCheck) {
      setHasModalOverlay(false);
      return;
    }
    const sync = () => setHasModalOverlay(hasAnyModal());
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(document.body, { childList: true });
    return () => observer.disconnect();
  }, [delayedMenuCheck]);

  const showCheckProgress = menuCheckInFlight
    && delayedMenuCheck
    && !settingsOpen
    && !activeModal
    && windowFocused
    && !hasModalOverlay;

  const updateWindowFocus = useCallback((focused: boolean) => {
    live.current.windowFocused = focused;
    setWindowFocused(focused);
  }, []);

  const canShowPassiveToast = useCallback(() => (
    !live.current.settingsOpen
    && !live.current.modal
    && live.current.windowFocused
    && !hasAnyModal()
  ), []);

  const applyBackendStatus = useCallback((next: UpdateState) => {
    if (next.seq <= lastSeqRef.current) return;
    lastSeqRef.current = next.seq;

    const previous = live.current.status;
    live.current.status = next;
    setStatus(next);

    if (!next.check.inFlight && next.check.id > lastHandledCheckIdRef.current) {
      lastHandledCheckIdRef.current = next.check.id;
      if (next.check.source && next.check.source !== "auto") {
        schedulerRef.current?.recordManualCheckFinished();
      }
      if (next.check.source === "menu" && canShowPassiveToast()) {
        const feedback = menuCheckToast(next, live.current.skippedVersion);
        if (feedback) showToast(feedback.msg, feedback.error);
      }
    }

    const prevTask = previous.task.kind;
    if (next.task.kind === "installing") {
      closeSettings();
      setModal({ kind: "task" });
      return;
    }
    if (
      prevTask === "installing"
      && (next.task.kind === "error" || next.task.kind === "installedPendingRestart")
    ) {
      setModal({ kind: "task" });
      return;
    }
    if (prevTask === "downloading" && next.task.kind === "ready") {
      if (canShowPassiveToast()) {
        showToast(`v${next.task.info.version} 已下载就绪，点击侧栏即可安装并重启。`);
      }
      return;
    }
    if (prevTask === "downloading" && next.task.kind === "error") {
      if (canShowPassiveToast()) {
        showToast("更新下载失败，点击侧栏查看详情或重试。", true);
      }
      return;
    }
    if (next.task.kind === "idle" && live.current.modal?.kind === "task") {
      setModal(null);
    }
  }, [canShowPassiveToast, closeSettings, showToast]);

  const runCommand = useCallback((
    promise: Promise<UpdateState>,
    onSuccess?: (result: UpdateState) => void,
  ) => {
    void promise.then(result => {
      if (!isValidUpdateState(result)) return;
      applyBackendStatus(result);
      onSuccess?.(result);
    }).catch(error => {
      showToast(String(error), true);
    });
  }, [applyBackendStatus, showToast]);

  const performCheck = useCallback(async (source: UpdateCheckSource) => {
    if (!isTauri()) return;
    const attempt = ++checkAttemptRef.current;
    const startSeq = lastSeqRef.current;
    try {
      const result = await api.checkForUpdate(source);
      if (isValidUpdateState(result)) applyBackendStatus(result);
    } catch (error) {
      const isStale = attempt !== checkAttemptRef.current
        || (lastSeqRef.current > startSeq && !live.current.status.check.inFlight);
      if (source !== "auto" && !isStale) {
        const message = String(error);
        const next: UpdateState = {
          ...live.current.status,
          check: {
            ...live.current.status.check,
            inFlight: false,
            source,
            checkedAt: Date.now(),
            outcome: { kind: "error", message, releaseUrl: RELEASES_LATEST_URL },
          },
        };
        live.current.status = next;
        setStatus(next);
        schedulerRef.current?.recordManualCheckFinished();
        if (source === "menu" && canShowPassiveToast()) showToast(message, true);
      }
    }
  }, [applyBackendStatus, canShowPassiveToast, showToast]);

  const checkFromSettings = useCallback(() => {
    if (live.current.blocked || live.current.config.busy) {
      showToast("请等待当前操作完成后再检查更新。", true);
      return;
    }
    if (isUpdateCheckBlocked(live.current.status.task)) return;
    void performCheck("settings");
  }, [performCheck, showToast]);

  const handleMenuCheckRequest = useEffectEvent(() => {
    if (live.current.settingsOpen) {
      checkFromSettings();
      return;
    }
    const canToast = live.current.windowFocused && !hasAnyModal();
    if (live.current.blocked || live.current.config.busy) {
      if (canToast) showToast("请等待当前操作完成后再检查更新。", true);
      return;
    }
    const task = live.current.status.task;
    if (task.kind === "downloading") {
      if (canToast) showToast(`正在后台下载 v${task.info.version}，可在侧栏或设置中查看进度。`);
      return;
    }
    if (task.kind === "installing") return;
    if (task.kind === "installedPendingRestart") {
      if (canToast) showToast(`v${task.info.version} 已安装，点击侧栏即可重启应用。`);
      return;
    }
    void performCheck("menu");
  });

  useEffect(() => {
    const onFocus = () => updateWindowFocus(true);
    const onBlur = () => updateWindowFocus(false);
    const onVisibility = () => {
      if (document.visibilityState === "hidden") updateWindowFocus(false);
    };
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);

    if (!isTauri()) {
      return () => {
        window.removeEventListener("focus", onFocus);
        window.removeEventListener("blur", onBlur);
        document.removeEventListener("visibilitychange", onVisibility);
      };
    }

    let active = true;
    void api.getUpdateState().then(result => {
      if (!active || !isValidUpdateState(result)) return;
      lastHandledCheckIdRef.current = Math.max(lastHandledCheckIdRef.current, result.check.id);
      applyBackendStatus(result);
    }).catch(() => {});

    const stateListener = listen<UpdateState>("app-update-state", event => {
      if (active && isValidUpdateState(event.payload)) applyBackendStatus(event.payload);
    });
    const menuListener = listen("app-update-check-requested", () => {
      if (active) handleMenuCheckRequest();
    });
    const focusListener = listen<boolean>("session-window-focus", event => {
      if (!active) return;
      const focused = Boolean(event.payload);
      updateWindowFocus(focused);
      if (focused) schedulerRef.current?.notifyFocus();
    });

    const scheduler = new UpdateCheckScheduler(() => performCheck("auto"));
    schedulerRef.current = scheduler;
    return () => {
      active = false;
      scheduler.dispose();
      schedulerRef.current = null;
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibility);
      void stateListener.then(off => off()).catch(() => {});
      void menuListener.then(off => off()).catch(() => {});
      void focusListener.then(off => off()).catch(() => {});
    };
  }, [applyBackendStatus, performCheck, updateWindowFocus]);

  const autoCheckPaused = isAutoCheckPaused(status.task);
  useEffect(() => {
    schedulerRef.current?.setEnabled(preference.autoCheck && !autoCheckPaused);
  }, [preference.autoCheck, autoCheckPaused]);

  const openDetails = useCallback((candidate: UpdateCandidate) => {
    if (hasForeignModal()) return;
    closeSettings();
    setModal({ kind: "details", candidate });
  }, [closeSettings]);

  const openTaskModal = useCallback(() => {
    if (hasForeignModal()) return;
    closeSettings();
    setModal({ kind: "task" });
  }, [closeSettings]);

  const closeModal = useCallback(() => {
    if (live.current.status.task.kind === "installing") return;
    setModal(null);
  }, []);

  const runProtectedExitAction = useCallback((
    label: string,
    busyMessage: string,
    execute: (discardConfigDraft: boolean) => void,
  ) => {
    if (live.current.blocked || live.current.config.busy) {
      showToast(busyMessage, true);
      return;
    }
    closeSettings();
    setModal(null);
    const run = (discardConfigDraft: boolean) => {
      if (live.current.blocked || live.current.config.busy) {
        showToast(busyMessage, true);
        return;
      }
      execute(discardConfigDraft);
    };
    if (live.current.config.dirty) {
      protectConfig(() => run(true), label);
      return;
    }
    run(false);
  }, [closeSettings, protectConfig, showToast]);

  const installReady = useCallback((artifactId: string) => {
    runProtectedExitAction(
      "安装更新并重启",
      "请等待当前操作完成后再安装更新。",
      discardConfigDraft => runCommand(api.installAndRestartUpdate(artifactId, discardConfigDraft)),
    );
  }, [runCommand, runProtectedExitAction]);

  const relaunchInstalled = useCallback((quitOnly = false) => {
    runProtectedExitAction(
      quitOnly ? "退出应用" : "重启应用",
      "请等待当前操作完成后再重启或退出应用。",
      discardConfigDraft => {
        const beforeSeq = lastSeqRef.current;
        runCommand(api.relaunchInstalledUpdate(quitOnly, discardConfigDraft), result => {
          if (result.seq > beforeSeq && result.task.kind === "installedPendingRestart") {
            setModal({ kind: "task" });
          }
        });
      },
    );
  }, [runCommand, runProtectedExitAction]);

  const openSidebarAction = useCallback(() => {
    const current = live.current.status;
    if (current.task.kind === "idle") {
      if (current.candidate) openDetails(current.candidate);
      return;
    }
    if (current.task.kind === "ready" && readyDivergence(current) === "matched") {
      if (current.check.inFlight) {
        showToast("正在检查更新，请稍候…");
        return;
      }
      installReady(current.task.info.artifactId);
      return;
    }
    openTaskModal();
  }, [installReady, openDetails, openTaskModal, showToast]);

  const startDownload = useCallback((artifactId: string, replaceReadyArtifactId: string | null = null) => {
    if (live.current.blocked || live.current.config.busy) {
      showToast("请等待当前操作完成后再更新。", true);
      return;
    }
    setModal(null);
    runCommand(api.downloadUpdate(artifactId, replaceReadyArtifactId));
  }, [runCommand, showToast]);

  const cancelDownload = useCallback((taskId: number) => {
    setModal(null);
    runCommand(api.cancelUpdateDownload(taskId));
  }, [runCommand]);

  const discardReady = useCallback((artifactId: string) => {
    runCommand(api.discardReadyUpdate(artifactId));
  }, [runCommand]);

  const skipVersion = useCallback((version: string) => {
    setPreference(current => ({ ...current, skippedVersion: version }));
    setModal(null);
  }, [setPreference]);

  const indicator = useMemo(
    () => sidebarUpdateIndicator(status, preference.skippedVersion),
    [status, preference.skippedVersion],
  );

  const sidebarAction = useMemo(
    () => indicator ? { ...indicator, onOpen: openSidebarAction } : undefined,
    [indicator, openSidebarAction],
  );

  return {
    status,
    skippedVersion: preference.skippedVersion,
    modal: activeModal,
    installing: status.task.kind === "installing",
    showCheckProgress,
    sidebarAction,
    checkFromSettings,
    openDetails,
    openTaskModal,
    closeModal,
    startDownload,
    cancelDownload,
    discardReady,
    installReady,
    relaunchInstalled: () => relaunchInstalled(false),
    quitInstalled: () => relaunchInstalled(true),
    skipVersion,
  };
}

export type AppUpdater = ReturnType<typeof useAppUpdater>;
