import { createContext, useCallback, useContext, useEffect, useEffectEvent, useState, type ReactNode } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import * as api from "../api";
import type { HostId, SessionMeta } from "../types";
import { useUiPreference } from "../useUiPreference";
import Modal from "./Modal";
import SettingsModal, { type RemoteHostSettings } from "./SettingsModal";

const ResumeInTerminal = createContext<(agent: string, session: SessionMeta, fork: boolean) => void>(() => {});
export const useResumeInTerminal = () => useContext(ResumeInTerminal);

type LaunchFailure = { message: string; agent: string; sessionId: string; fork: boolean; host: HostId };

export default function TerminalActionsProvider({ host, blocked, currentVersion, onCheckUpdates, toast, remoteHosts, children }: {
  host: HostId;
  blocked: boolean;
  currentVersion: string;
  onCheckUpdates: () => void;
  toast: (message: string, error?: boolean) => void;
  remoteHosts: RemoteHostSettings;
  children: ReactNode;
}) {
  const [preference] = useUiPreference("terminal");
  const [dialog, setDialog] = useState<"settings" | LaunchFailure | null>(null);

  const openSettings = useEffectEvent(() => {
    // Don't stack over a pending confirmation or interrupt an operation already in progress.
    if (!blocked && !document.querySelector('[aria-modal="true"]')) setDialog("settings");
  });
  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const listener = listen("app-settings-requested", () => { if (active) openSettings(); });
    void listener.catch(() => {});
    return () => { active = false; void listener.then(off => off()).catch(() => {}); };
  }, []);

  const resume = useCallback(async (agent: string, session: SessionMeta, fork: boolean) => {
    try {
      await api.resumeInTerminal(agent, session.sessionId, session.cwd ?? undefined, fork, preference, host);
    } catch (err) {
      const message = String(err);
      if (document.querySelector('[aria-modal="true"]')) toast(message, true);
      else setDialog({ message, agent, sessionId: session.sessionId, fork, host });
    }
  }, [host, preference, toast]);

  const copy = async ({ agent, sessionId, fork, host: targetHost }: LaunchFailure) => {
    try {
      const command = await api.resumeCommand(agent, sessionId, fork, targetHost);
      if (!command) throw Error("该 Agent 不支持恢复会话");
      await writeText(command);
      toast(fork ? "已复制分叉命令" : "已复制恢复命令");
    } catch (err) { toast(String(err), true); }
  };
  const close = () => setDialog(null);

  return (
    <ResumeInTerminal.Provider value={resume}>
      {children}
      {dialog === "settings" ? (
        <SettingsModal
          onClose={close}
          remoteHosts={remoteHosts}
          currentVersion={currentVersion}
          onCheckUpdates={onCheckUpdates}
        />
      ) : dialog && (
        <Modal title={dialog.fork ? "无法在终端分叉会话" : "无法在终端恢复会话"} onClose={close}>
          <p className="modal-body terminal-launch-error">{dialog.message}</p>
          <div className="modal-actions">
            <button type="button" onClick={() => setDialog("settings")}>终端设置…</button>
            <button type="button" onClick={() => void copy(dialog)}>{dialog.fork ? "复制分叉命令" : "复制恢复命令"}</button>
          </div>
        </Modal>
      )}
    </ResumeInTerminal.Provider>
  );
}
