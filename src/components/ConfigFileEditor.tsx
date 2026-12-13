import { useEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";
import Notice from "./Notice";
import UiIcon from "./UiIcon";
import type { ConfigValidation, HostId, WorkspaceFile } from "../types";
import * as api from "../api";

interface FileProps {
  host: HostId;
  file: WorkspaceFile;
  agent: string;
  connectionId: number;
  disabled: boolean;
  onSaved: (key: string, content: string) => Promise<void>;
  onDirtyChange: (key: string, dirty: boolean) => void;
  onSavingChange: (saving: boolean) => void;
}

export default function ConfigFileEditor({
  host,
  file,
  agent,
  connectionId,
  disabled,
  onSaved,
  onDirtyChange,
  onSavingChange,
}: FileProps) {
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState("");
  // 保留编辑开始时的文件版本，避免重新读取后覆盖外部修改。
  const baseline = useRef({ content: file.content, revision: file.revision });
  const [validation, setValidation] = useState<ConfigValidation>(
    file.validation,
  );
  const [checking, setChecking] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const validationGen = useRef(0);
  const gutterRef = useRef<HTMLPreElement>(null);
  const dirty =
    editing &&
    (baseline.current.content === null || draft !== baseline.current.content);
  const text = editing ? draft : (file.content ?? "");
  const lineCount = text.split("\n").length;

  useEffect(() => {
    if (!editing) return;
    const gen = ++validationGen.current;
    setChecking(true);
    const timer = window.setTimeout(() => {
      api
        .validateConfigContent(agent, file.key, draft, host)
        .then((result) => {
          if (gen === validationGen.current) setValidation(result);
        })
        .catch((e) => {
          if (gen === validationGen.current)
            setValidation({
              valid: false,
              error: `无法校验：${String(e)}`,
            });
        })
        .finally(() => {
          if (gen === validationGen.current) setChecking(false);
        });
    }, 300);
    return () => {
      window.clearTimeout(timer);
      validationGen.current++;
    };
  }, [host, agent, file.key, editing, draft, connectionId]);

  useEffect(
    () => () => onDirtyChange(file.key, false),
    [file.key, onDirtyChange],
  );

  const startEdit = () => {
    baseline.current = { content: file.content, revision: file.revision };
    const initial =
      file.content ??
      (file.key.endsWith(".json") || file.key.endsWith(".jsonc") ? "{}\n" : "");
    setDraft(initial);
    setEditing(true);
    setOpen(true);
    setError(null);
    onDirtyChange(file.key, file.content === null);
  };

  const cancelEdit = () => {
    setEditing(false);
    setError(null);
    onDirtyChange(file.key, false);
  };

  const saveEdit = async () => {
    if (disabled || saving || checking || !dirty || !validation.valid) return;
    setSaving(true);
    onSavingChange(true);
    setError(null);
    try {
      await api.updateConfigFile(
        agent,
        file.key,
        draft,
        baseline.current.revision,
        host,
      );
      onDirtyChange(file.key, false);
      setEditing(false);
      await onSaved(file.key, draft);
    } catch (e) {
      setError(String(e));
    } finally {
      setSaving(false);
      onSavingChange(false);
    }
  };

  const displayedValidation = editing ? validation : file.validation;
  return (
    <article
      className={`config-file${dirty ? " is-dirty" : ""}${!file.present && !editing ? " is-absent" : ""}`}
      data-file-key={file.key}
    >
      <div className="config-file-head">
        <button
          type="button"
          className="config-file-toggle"
          onClick={() => setOpen(!open)}
          aria-expanded={open}
          title={file.path}
        >
          <UiIcon icon={open ? ChevronDown : ChevronRight} className="caret" />
          <strong>{file.label}</strong>
          {!file.present && !editing && (
            <span className="status-tag">尚未创建</span>
          )}
          {dirty && <span className="status-tag" data-tone="warning">未保存</span>}
          {(file.present || editing) && (
            <span className="config-line-count">{lineCount} 行</span>
          )}
        </button>
        {!editing && (
          <button type="button" className="config-file-action btn-sm" onClick={startEdit} disabled={disabled}>
            {file.present ? "编辑" : "创建"}
          </button>
        )}
      </div>
      {open && (
        <div>
          <div className="config-file-path">{file.path}</div>
          <div
            className="config-code"
            style={{ "--config-lines": lineCount } as React.CSSProperties}
          >
            <pre
              className="config-line-numbers"
              ref={gutterRef}
              aria-hidden="true"
            >
              {Array.from({ length: lineCount }, (_, i) => i + 1).join("\n")}
            </pre>
            {editing ? (
              <textarea
                aria-label={`${file.label} 配置内容`}
                value={draft}
                wrap="off"
                spellCheck={false}
                autoCapitalize="off"
                autoCorrect="off"
                autoFocus
                disabled={disabled || saving}
                onChange={(e) => {
                  const value = e.target.value;
                  setDraft(value);
                  onDirtyChange(
                    file.key,
                    baseline.current.content === null ||
                      value !== baseline.current.content,
                  );
                  setError(null);
                }}
                onScroll={(e) => {
                  if (gutterRef.current)
                    gutterRef.current.scrollTop = e.currentTarget.scrollTop;
                }}
                onKeyDown={(e) => {
                  if ((e.metaKey || e.ctrlKey) && e.key === "s") {
                    e.preventDefault();
                    void saveEdit();
                  }
                }}
              />
            ) : (
              <pre
                className="code config-json"
                tabIndex={0}
                aria-label={`${file.label} 配置内容（只读）`}
                onScroll={(e) => {
                  if (gutterRef.current)
                    gutterRef.current.scrollTop = e.currentTarget.scrollTop;
                }}
              >
                {text || "暂无内容"}
              </pre>
            )}
          </div>
          {(editing || !displayedValidation.valid) && (
            <div className="config-editor-footer">
              <span
                className={
                  !displayedValidation.valid
                    ? "validation-error"
                    : "validation-ok"
                }
                role="status"
              >
                {editing && checking
                  ? "校验中…"
                  : displayedValidation.valid
                    ? file.key.endsWith(".json") ||
                      file.key.endsWith(".jsonc") ||
                      file.key.endsWith(".toml")
                      ? "已校验"
                      : "文本"
                    : displayedValidation.error}
              </span>
              {editing && (
                <div className="config-edit-buttons">
                  <button type="button" onClick={cancelEdit} disabled={saving}>
                    取消编辑
                  </button>
                  <button
                    type="button"
                    className="primary"
                    onClick={saveEdit}
                    disabled={
                      disabled ||
                      saving ||
                      checking ||
                      !dirty ||
                      !validation.valid
                    }
                  >
                    {saving ? "保存中…" : "保存"}
                  </button>
                </div>
              )}
            </div>
          )}
        </div>
      )}
      {error && (
        <Notice tone="error">{error}</Notice>
      )}
      {!open && !file.validation.valid && (
        <Notice tone="error">{file.validation.error}</Notice>
      )}
    </article>
  );
}
