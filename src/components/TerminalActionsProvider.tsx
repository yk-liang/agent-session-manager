import { createContext, useCallback, useContext, useEffect, useEffectEvent, useState, type ReactNode } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import * as api from "../api";
import { terminalNames, terminalPreferences, type TerminalOptions } from "../terminal";
import type { SessionMeta } from "../types";
import { useUiPreference } from "../useUiPreference";
import { CheckboxField } from "./Checkbox";
import Dropdown from "./Dropdown";
import Modal from "./Modal";
import Notice from "./Notice";

const ResumeInTerminal = createContext<(agent: string, session: SessionMeta, fork: boolean) => void>(() => {});
export const useResumeInTerminal = () => useContext(ResumeInTerminal);

function AppSettings({
  currentVersion,
  onCheckUpdates,
  onClose,
}: {
  currentVersion: string;
  onCheckUpdates: () => void;
  onClose: () => void;
}) {
  const [preference, setPreference] = useUiPreference("terminal");
  const [updates, setUpdates] = useUiPreference("updates");
  const [options, setOptions] = useState<TerminalOptions>();
  const [queryFailed, setQueryFailed] = useState(false);
  useEffect(() => {
    let active = true;
    void api.terminalOptions().then(result => { if (active) setOptions(result); })
      .catch(() => { if (active) setQueryFailed(true); });
    return () => { active = false; };
  }, []);

  const unavailable = options && preference !== "auto" && !options.available.includes(preference);
  const automatic = options?.automatic ? `自动（当前：${terminalNames[options.automatic]}）` : "自动";
  const available = options?.available.map(id => ({ id, name: terminalNames[id] })) ?? [];
  return (
    <Modal title="设置" onClose={onClose}>
      <div className="settings-field">
        <span>恢复会话使用的终端</span>
        <Dropdown label="恢复会话使用的终端" value={!options || unavailable ? null : preference}
          options={[{ id: "auto", name: automatic }, ...available]}
          disabled={!options} placeholder={options || queryFailed ? "选择终端" : "正在查询…"} onChange={id => {
            const next = terminalPreferences.find(choice => choice === id);
            if (next) setPreference(next);
          }} />
      </div>
      {queryFailed && <Notice tone="error">无法查询终端</Notice>}
      {unavailable && <Notice>{terminalNames[preference]} 不可用</Notice>}
      <div className="settings-divider" />
      <div className="settings-field">
        <CheckboxField
          label="自动检查更新"
          checked={updates.autoCheck}
          onChange={autoCheck => setUpdates(current => ({ ...current, autoCheck }))}
        />
        <div className="settings-update-actions">
          {currentVersion && <span className="settings-version">v{currentVersion}</span>}
          <button
            type="button"
            className="btn-sm"
            onClick={() => {
              onClose();
              onCheckUpdates();
            }}
          >
            立即检查更新
          </button>
        </div>
      </div>
    </Modal>
  );
}

type LaunchFailure = { message: string; agent: string; sessionId: string; fork: boolean };

export default function TerminalActionsProvider({ blocked, currentVersion, onCheckUpdates, toast, children }: {
  blocked: boolean;
  currentVersion: string;
  onCheckUpdates: () => void;
  toast: (message: string, error?: boolean) => void;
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
      await api.resumeInTerminal(agent, session.sessionId, session.cwd ?? undefined, fork, preference);
    } catch (err) {
      const message = String(err);
      if (document.querySelector('[aria-modal="true"]')) toast(message, true);
      else setDialog({ message, agent, sessionId: session.sessionId, fork });
    }
  }, [preference, toast]);
  const copy = async ({ agent, sessionId, fork }: LaunchFailure) => {
    try {
      const command = await api.resumeCommand(agent, sessionId, fork);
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
        <AppSettings currentVersion={currentVersion} onCheckUpdates={onCheckUpdates} onClose={close} />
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
