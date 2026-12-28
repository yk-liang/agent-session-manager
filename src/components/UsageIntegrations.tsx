import { useCallback, useEffect, useId, useState } from "react";
import * as api from "../api";
import type { UsageIntegration } from "../types";
import { shortPath } from "../utils";
import AgentIcon from "./AgentIcon";
import Notice from "./Notice";

const sources = [
  { id: "codex", name: "Codex", usage: "codex exec --ephemeral", change: "在用户配置中添加 Hook" },
  { id: "claude", name: "Claude Code", usage: "claude -p --no-session-persistence", change: "添加本地插件市场并安装用户级 Mod" },
  { id: "pi", name: "Pi", usage: "pi --no-session", change: "安装用户级扩展" },
  { id: "opencode", name: "OpenCode v2", usage: "OPENCODE_DB=:memory:", change: "安装全局服务端插件" },
];

const reveal = (element: HTMLElement | null) => { element?.scrollIntoView({ block: "nearest" }); };

export default function UsageIntegrations() {
  const headingId = useId();
  const [integrations, setIntegrations] = useState<UsageIntegration[] | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  const [failure, setFailure] = useState<{ agent?: string; message: string } | null>(null);

  const load = useCallback(async () => {
    setPending("list");
    setFailure(null);
    try {
      setIntegrations(await api.listUsageIntegrations());
    } catch (error) {
      setFailure({ message: String(error) });
    } finally {
      setPending(null);
    }
  }, []);
  useEffect(() => { void load(); }, [load]);

  const setEnabled = async (agent: string, enabled: boolean, trigger: HTMLElement) => {
    trigger.closest("li")?.focus();
    setPending(agent);
    setConfirming(null);
    setFailure(null);
    try {
      const updated = await api.setUsageIntegration(agent, enabled);
      setIntegrations(current => current && current.map(item => item.agent === agent ? updated : item));
    } catch (error) {
      setFailure({ agent, message: String(error) });
      // 失败前可能已改动部分内容，重新读取实际状态。
      await api.listUsageIntegrations().then(setIntegrations, () => {});
    } finally {
      setPending(null);
    }
  };

  const recheck = (label: string) => ({ label, onClick: () => void load(), disabled: pending !== null });

  return (
    <section className="settings-section" aria-labelledby={headingId}>
      <h3 className="settings-section-title" id={headingId}>临时会话用量</h3>
      <p className="settings-description">即使 ASM 已退出，也能统计本机临时会话的用量。</p>
      {failure && !failure.agent && <Notice tone="error" action={recheck("重试")}>无法读取安装状态：{failure.message}</Notice>}
      {!integrations && !failure && <p className="settings-empty" role="status">正在读取安装状态…</p>}
      {integrations && <ul className="settings-integration-list">
        {sources.map(({ id, name, usage, change }) => {
          const integration = integrations.find(item => item.agent === id);
          if (!integration) return null;
          const { enabled, path, issue } = integration;
          const busy = pending === id;
          const expanded = confirming === id && !enabled && !issue;
          const status = busy ? (enabled ? "移除中…" : "启用中…")
            : issue ? (enabled ? "需处理" : "不可用")
            : enabled && "已安装";
          const action = enabled ? "移除" : expanded ? "取消" : "启用";
          return (
            <li key={id} tabIndex={-1} aria-label={name} aria-busy={busy}>
              <div className="settings-integration-row">
                <AgentIcon agent={id} />
                <span className="settings-integration-name">{name}</span>
                <span role="status">
                  {status && <span className="status-tag" data-tone={busy ? "info" : issue ? "warning" : "success"}>{status}</span>}
                </span>
                <button type="button" className="btn-sm" aria-label={`${action} ${name} 临时会话用量`}
                  aria-expanded={enabled ? undefined : expanded} disabled={pending !== null || (!enabled && !!issue)}
                  onClick={event => {
                    if (enabled) void setEnabled(id, false, event.currentTarget);
                    else setConfirming(expanded ? null : id);
                  }}>{action}</button>
              </div>
              {(enabled || expanded || (issue && path)) && <div className="settings-integration-details">
                {expanded && <>
                  <p>适用于 <code>{usage}</code></p>
                  <p>将{change}，并以 {name} 的本机权限运行。</p>
                </>}
                <p>位置 <code title={path}>{shortPath(path)}</code></p>
                {id === "codex" && !issue && <p>需在 Codex 中运行 <code>/hooks</code> 信任此 Hook，才会开始记录。</p>}
                {expanded && <button type="button" className="btn-sm primary" ref={reveal} disabled={pending !== null}
                  onClick={event => void setEnabled(id, true, event.currentTarget)}>确认启用</button>}
              </div>}
              {issue && <Notice tone="warning" action={recheck("重新检查")}>{issue}</Notice>}
              {failure?.agent === id && <Notice tone="error">操作失败：{failure.message}</Notice>}
            </li>
          );
        })}
      </ul>}
      <p className="settings-footnote">仅记录模型与提供商、会话与请求标识、时间、Token 用量和是否失败。启用或移除后，请重启相关客户端或服务。移除后仍保留已有用量。</p>
    </section>
  );
}
