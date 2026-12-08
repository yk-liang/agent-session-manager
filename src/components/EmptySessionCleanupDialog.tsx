import { useEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { previewEmptySessions } from "../api";
import type { AgentInfo, EmptySessionCandidate, HostId } from "../types";
import { QODER_CN } from "../sessionSources";
import { displaySessionId, formatLocalDateTime, formatSize, sessionKey, shortPath } from "../utils";
import { Checkbox } from "./Checkbox";
import Modal from "./Modal";
import ReadDiagnostics from "./ReadDiagnostics";
import UiIcon from "./UiIcon";

interface Props {
  host: HostId;
  agent: AgentInfo;
  project: string | null;
  scopeLabel: string;
  onConfirm: (sessions: EmptySessionCandidate[]) => void;
  onCancel: () => void;
}

export default function EmptySessionCleanupDialog({ host, agent, project, scopeLabel, onConfirm, onCancel }: Props) {
  const [preview, setPreview] = useState<Awaited<ReturnType<typeof previewEmptySessions>> | null>(null);
  const [excluded, setExcluded] = useState<ReadonlySet<string>>(new Set());
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    void previewEmptySessions(agent.id, project, host).then(
      result => { if (active) setPreview(result); },
      error => { if (active) setPreview({ sessions: [], kept: 0, warnings: [String(error)] }); },
    );
    return () => { active = false; };
  }, [host, agent.id, project, attempt]);

  const sessions = preview?.sessions ?? [];
  const targets = sessions.filter(session => !excluded.has(sessionKey(session)));
  const kept = preview?.kept ?? 0;
  const retry = () => { setPreview(null); setExcluded(new Set()); setAttempt(value => value + 1); };
  const action = agent.deletePolicy === "trash" ? "移入废纸篓" : "永久删除";

  return <Modal title="清理空会话" onClose={onCancel}>
    <div className="modal-body empty-cleanup-body" aria-busy={!preview}>
      <p className="empty-cleanup-scope" title={scopeLabel}>{agent.displayName} · {shortPath(scopeLabel)}</p>
      <p className="empty-cleanup-message" role="status">
        {!preview ? "正在检查…" : !sessions.length ? "没有可清理的空会话。" : !targets.length
          ? "请选择要清理的会话。" : <>将所选 <strong>{targets.length} 个空会话</strong>{action}。</>}
      </p>
      {(sessions.length > 0 || kept > 0) && (
        <details className="empty-cleanup-targets">
          <summary><UiIcon icon={ChevronRight} className="details-caret" />{sessions.length ? `查看名单（${sessions.length} 个）` : "查看详情"}</summary>
          {kept > 0 && <p className="empty-cleanup-note">{sessions.length > 0 && "另有 "}{kept} 个未列入清理。</p>}
          {sessions.length > 0 && (
            <ul className="batch-targets">
              {sessions.map(session => {
                const key = sessionKey(session), id = displaySessionId(session);
                const title = session.title?.trim() || "无标题会话";
                const edition = session.sourceId === QODER_CN ? " · CN" : "";
                return <li key={key}>
                  <label className="session-card-selection">
                    <Checkbox checked={!excluded.has(key)} aria-label={`选中空会话：${title}，${id}${edition}（${session.displayProject}）`}
                      onChange={checked => setExcluded(previous => {
                        const next = new Set(previous);
                        if (checked) next.delete(key); else next.add(key);
                        return next;
                      })} />
                    <span className="empty-cleanup-entry">
                      <strong>{title}</strong>{edition}
                      <small className="session-location">
                        <span>
                          {session.reason}
                          {session.sizeBytes != null ? ` · ${formatSize(session.sizeBytes)}` : ""}
                          {session.modifiedAt && <> · 最后修改 <time dateTime={session.modifiedAt}>
                            {formatLocalDateTime(session.modifiedAt)}
                          </time></>}
                        </span>
                        <span title={session.displayProject}>{shortPath(session.displayProject)}</span>
                        <code>{id}</code>
                      </small>
                    </span>
                  </label>
                </li>;
              })}
            </ul>
          )}
        </details>
      )}
      {!!preview?.warnings.length && <ReadDiagnostics title="部分会话无法核对，已保留" errors={preview.warnings} retry={retry} />}
    </div>
    <div className="modal-actions">
      <button type="button" autoFocus onClick={onCancel}>{preview && !sessions.length ? "关闭" : "取消"}</button>
      {sessions.length > 0 && <button type="button" className="danger solid" disabled={!targets.length}
        onClick={() => onConfirm(targets)}>{action}</button>}
    </div>
  </Modal>;
}
