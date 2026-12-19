import { createContext, useCallback, useContext, useState, type ReactNode } from "react";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import * as api from "../api";
import type { HostId, SessionMeta } from "../types";
import { useUiPreference } from "../useUiPreference";
import Modal from "./Modal";

const ResumeInTerminal = createContext<(agent: string, session: SessionMeta, fork: boolean) => void>(() => {});
export const useResumeInTerminal = () => useContext(ResumeInTerminal);

type LaunchFailure = { message: string; agent: string; sessionId: string; fork: boolean; host: HostId };

export default function TerminalActionsProvider({ host, onOpenSettings, toast, children }: {
  host: HostId;
  onOpenSettings: () => void;
  toast: (message: string, error?: boolean) => void;
  children: ReactNode;
}) {
  const [preference] = useUiPreference("terminal");
  const [failure, setFailure] = useState<LaunchFailure | null>(null);

  const resume = useCallback(async (agent: string, session: SessionMeta, fork: boolean) => {
    try {
      await api.resumeInTerminal(agent, session.sessionId, session.cwd ?? undefined, fork, preference, host);
    } catch (err) {
      const message = String(err);
      if (document.querySelector('[aria-modal="true"]')) toast(message, true);
      else setFailure({ message, agent, sessionId: session.sessionId, fork, host });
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

  return (
    <ResumeInTerminal.Provider value={resume}>
      {children}
      {failure && (
        <Modal title={failure.fork ? "无法在终端分叉会话" : "无法在终端恢复会话"} onClose={() => setFailure(null)}>
          <p className="modal-body terminal-launch-error">{failure.message}</p>
          <div className="modal-actions">
            <button
              type="button"
              onClick={() => {
                setFailure(null);
                onOpenSettings();
              }}
            >
              终端设置…
            </button>
            <button type="button" onClick={() => void copy(failure)}>
              {failure.fork ? "复制分叉命令" : "复制恢复命令"}
            </button>
          </div>
        </Modal>
      )}
    </ResumeInTerminal.Provider>
  );
}
