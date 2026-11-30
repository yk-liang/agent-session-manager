import { useEffect, useState } from "react";
import { ChevronRight } from "lucide-react";
import { previewEmptySessions } from "../api";
import type { AgentInfo, EmptySessionCandidate } from "../types";
import { QODER_CN } from "../sessionSources";
import { displaySessionId, formatLocalDateTime, formatSize, sessionKey, shortPath } from "../utils";
import { Checkbox } from "./Checkbox";
import Modal from "./Modal";
import ReadDiagnostics from "./ReadDiagnostics";
import UiIcon from "./UiIcon";

interface Props {
  agent: AgentInfo;
  project: string | null;
  scopeLabel: string;
  onConfirm: (sessions: EmptySessionCandidate[]) => void;
  onCancel: () => void;
}

export default function EmptySessionCleanupDialog({ agent, project, scopeLabel, onConfirm, onCancel }: Props) {
  const [preview, setPreview] = useState<Awaited<ReturnType<typeof previewEmptySessions>> | null>(null);
  const [excluded, setExcluded] = useState<ReadonlySet<string>>(new Set());
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let active = true;
    void previewEmptySessions(agent.id, project).then(
      result => { if (active) setPreview(result); },
      error => { if (active) setPreview({ sessions: [], kept: 0, warnings: [String(error)] }); },
    );
    return () => { active = false; };
  }, [agent.id, project, attempt]);

  const sessions = preview?.sessions ?? [];
  const targets = sessions.filter(session => !excluded.has(sessionKey(session)));
  const retry = () => { setPreview(null); setExcluded(new Set()); setAttempt(value => value + 1); };
  const toTrash = agent.deletePolicy === "trash";
  const action = toTrash ? "移入废纸篓" : "永久删除";

  return <Modal title="清理空会话" onClose={onCancel}>
    <div className="modal-body empty-cleanup-body" aria-busy={!preview}>
      <p>范围：{agent.displayName} · {shortPath(scopeLabel)}</p>
      {!preview ? <p role="status">正在检查空会话…</p> : sessions.length === 0
        ? <p role="status">没有可清理的空会话。</p> : <>
          <p role="status">将所选 <strong className="deletion-count">{targets.length} 个空会话</strong>{action}。{toTrash ? "可从废纸篓还原。" : "删除后无法恢复。"}</p>
          <p className="empty-cleanup-note">只列出已核验的空会话。执行前会再次核对，预览后发生变化的会话会保留。</p>
          <details className="empty-cleanup-targets">
            <summary><UiIcon icon={ChevronRight} className="details-caret" />查看候选名单（{sessions.length} 个）</summary>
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
          </details>
        </>}
      {!!preview?.kept && <p className="empty-cleanup-note">另有 {preview.kept} 个空会话未通过清理核验，已保留。</p>}
      {!!preview?.warnings.length && <ReadDiagnostics title="部分会话无法核对，已保留" errors={preview.warnings} retry={retry} />}
    </div>
    <div className="modal-actions">
      <button type="button" autoFocus onClick={onCancel}>{preview && !sessions.length ? "关闭" : "取消"}</button>
      {sessions.length > 0 && <button type="button" className="danger solid" disabled={!targets.length}
        onClick={() => onConfirm(targets)}>{action}</button>}
    </div>
  </Modal>;
}
