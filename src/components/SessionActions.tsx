import { Archive, ArchiveRestore, Copy, Terminal, Trash2, type LucideIcon } from "lucide-react";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import * as api from "../api";
import type { AgentInfo, HostId, SessionMeta } from "../types";
import { canDeleteSession, displaySessionId } from "../utils";
import UiIcon from "./UiIcon";
import { useResumeInTerminal } from "./TerminalActionsProvider";

interface Props {
  host: HostId;
  agent: AgentInfo;
  session: SessionMeta;
  onRequestDelete: (session: SessionMeta) => void;
  onToggleArchive: (session: SessionMeta) => void;
  toast: (message: string, error?: boolean) => void;
  compact?: boolean;
  disabled: boolean;
}

export default function SessionActions({ host, agent, session, onRequestDelete, onToggleArchive, toast, compact = false, disabled }: Props) {
  const resume = useResumeInTerminal();
  const canResume = agent.supportsResume !== false && !session.archived && session.hasTranscript && !session.subagent && (session.codex?.canResume ?? true)
    && (!agent.resumeEntrypoint || session.entrypoint === agent.resumeEntrypoint);
  const canDelete = canDeleteSession(agent, session);
  if (!canResume && !canDelete && !agent.supportsArchive) return null;

  const copyResume = async () => {
    try {
      const command = await api.resumeCommand(agent.id, session.sessionId, false, host);
      if (!command) {
        toast("该 Agent 不支持恢复会话", true);
        return;
      }
      await writeText(command);
      toast("已复制恢复命令");
    } catch (error) {
      toast(String(error), true);
    }
  };

  const button = (label: string, icon: LucideIcon, onClick: () => void, danger = false) => (
    <button type="button" className={compact ? (danger ? "btn-icon btn-ghost danger" : "btn-icon btn-ghost") : danger ? "danger" : undefined} disabled={disabled}
      aria-label={compact ? `${label}（${session.title || displaySessionId(session)}）` : undefined} onClick={onClick}>
      {compact ? <>
        <UiIcon icon={icon} />
        <span className="session-action-tooltip" aria-hidden="true">{label}</span>
      </> : label}
    </button>
  );

  const buttons = (
    <>
      {canResume && button("复制恢复命令", Copy, copyResume)}
      {canResume && button("在终端恢复", Terminal, () => resume(agent.id, session, false))}
      {canResume && !compact && agent.supportsFork && (
        <button type="button" disabled={disabled} onClick={() => resume(agent.id, session, true)}>分叉会话</button>
      )}
      {agent.supportsArchive && button(session.archived ? "取消归档" : "归档",
        session.archived ? ArchiveRestore : Archive, () => onToggleArchive(session))}
      {canDelete && button("删除", Trash2, () => onRequestDelete(session), true)}
    </>
  );

  return compact ? <div className="session-card-actions" role="group" aria-label="会话快捷操作">{buttons}</div> : buttons;
}
