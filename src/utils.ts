import type { AgentInfo, SessionMeta, SessionRef } from "./types";

export function formatClient(agentName: string, client?: string | null, version?: string | null) {
  const recorded = client?.trim();
  const name = !recorded ? agentName
    : recorded.toLowerCase().startsWith(agentName.toLowerCase()) ? recorded
    : recorded === "cli" ? `${agentName} CLI`
    : `${agentName} (${recorded})`;
  const release = version?.trim();
  return { name, version: release, label: release ? `${name} ${release}` : name };
}

export function sourceProjectKey(projectDir: string, sourceId?: string): string {
  return JSON.stringify(sourceId ? [sourceId, projectDir] : [projectDir]);
}

export function sessionKey(session: SessionRef): string {
  return JSON.stringify(session.sourceId ? [session.sourceId, session.projectDir, session.sessionId] : [session.projectDir, session.sessionId]);
}

export function displaySessionId(session: SessionMeta): string {
  return session.subagent?.id ?? session.sessionId;
}

/** 侧聊与侧问也有 fork 来源；子智能体单独由会话树表示。 */
export function sessionForkLabel(session: SessionMeta): "side chat" | "side question" | "branch" | undefined {
  if (session.subagent) return;
  if (session.fork) {
    if (session.fork.kind === "sideQuestion") return "side question";
    if (session.fork.kind === "sideChat") return "side chat";
    return "branch";
  }
  if (!session.codex) return;
  if (session.codex.sideChat) return "side chat";
  return session.codex.forkedFromId ? "branch" : undefined;
}

export function sessionForkParentId(session: SessionMeta): string | undefined {
  return session.fork?.parentId ?? session.codex?.forkedFromId;
}

/** 统计未完成或计数不可信时不能判空。 */
export function isEmptySession(session: SessionMeta) {
  if (session.statsPending || session.statsUnknown) return false;
  const thread = session.codex;
  return thread && (!thread.canResume || ["exec", "mcp", "appServer"].includes(thread.source ?? "")) && thread.empty !== undefined
    ? thread.empty : session.realUserCount === 0 && (!session.subagent || session.assistantCount === 0);
}

export function canDeleteSession(agent: AgentInfo | undefined, session: SessionMeta): boolean {
  return !!agent && agent.deletePolicy !== "readOnly" && session.canDelete !== false;
}

export function compareTimestamps(a: string | null, b: string | null): number {
  if (a === b) return 0;
  const left = a ? Date.parse(a) : NaN;
  const right = b ? Date.parse(b) : NaN;
  if (!Number.isFinite(left)) return Number.isFinite(right) ? -1 : 0;
  return Number.isFinite(right) ? left - right : 1;
}

export function relativeTime(iso: string | null): string {
  if (!iso) return "—";
  const timestamp = new Date(iso).getTime();
  if (Number.isNaN(timestamp)) return iso;
  const elapsedMs = Date.now() - timestamp;
  const minutes = Math.floor(elapsedMs / 60000);
  if (minutes < 1) return "刚刚";
  if (minutes < 60) return `${minutes} 分钟前`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} 小时前`;
  const day = Math.floor(hours / 24);
  if (day < 30) return `${day} 天前`;
  return new Date(timestamp).toLocaleDateString("zh-CN");
}

export function formatLocalDateTime(iso: string | null): string {
  if (!iso) return "—";
  const date = new Date(iso);
  return Number.isNaN(date.getTime()) ? iso : date.toLocaleString("zh-CN");
}

export function formatMessageTimestamp(timestamp: string): string | undefined {
  const date = new Date(timestamp);
  if (!Number.isFinite(date.getTime())) return;
  const pad = (value: number) => String(value).padStart(2, "0");
  const year = String(date.getFullYear()).padStart(4, "0");
  return `${year}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

export function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
}

export function shortPath(path: string | null): string {
  if (!path) return "";
  if (path.startsWith("/root/")) return "~" + path.slice("/root".length);
  for (const usersDir of ["/Users/", "/home/"]) {
    if (!path.startsWith(usersDir)) continue;
    const separator = path.indexOf("/", usersDir.length);
    if (separator > usersDir.length) return "~" + path.slice(separator);
  }
  return path;
}

/** 按 fish 风格逐级缩写目录直到放得下，仍放不下时省略前面的目录。 */
export function fitPath(path: string, fits: (label: string) => boolean) {
  if (fits(path)) return path;

  const parts = path.split("/");
  const trailingSlash = path.endsWith("/");
  if (trailingSlash) parts.pop();
  const leaf = parts.pop();
  if (!parts.length || !leaf) return path;

  const suffix = trailingSlash ? `${leaf}/` : leaf;
  const compact = [...parts];
  for (const [index, part] of parts.entries()) {
    if (!part || part === "~" || part === "." || part === "..") continue;
    compact[index] = Array.from(part).slice(0, part.startsWith(".") ? 2 : 1).join("");
    const label = [...compact, suffix].join("/");
    if (fits(label)) return label;
  }
  for (let start = 1; start <= parts.length; start++) {
    const label = ["…", ...parts.slice(start), suffix].join("/");
    if (fits(label)) return label;
  }
  return suffix;
}

/** 项目内的路径显示为相对路径，其余缩写用户目录。 */
export function displayPath(path: string, cwd?: string | null) {
  const root = cwd?.replace(/\/$/, "");
  if (root && path === root) return ".";
  if (root && path.startsWith(`${root}/`)) return path.slice(root.length + 1);
  return shortPath(path);
}

export function splitPath(path: string) {
  const slash = path.lastIndexOf("/", path.length - 2);
  return slash < 0 ? { dir: "", name: path } : { dir: path.slice(0, slash), name: path.slice(slash + 1) };
}

/** 卡片标题里的长路径只保留末尾放得下的几级，前面以 … 代替。 */
export function compactPath(path: string, limit = 32) {
  if (path.length <= limit) return path;
  const parts = path.replace(/\/$/, "").split("/");
  for (let start = 1; start < parts.length - 1; start++) {
    const label = ["…", ...parts.slice(start)].join("/");
    if (label.length <= limit) return label;
  }
  return `…/${parts[parts.length - 1]}`;
}

/** 命令标题里的路径：项目内转为相对路径，其余长路径只保留末尾几级。 */
export function titlePaths(text: string, cwd?: string | null) {
  const root = cwd?.replace(/\/$/, "");
  return text.replace(/(?<![\w.~:/-])(?:~\/|\/)[^\s'"|;&<>()]+/g, path => {
    const relative = root && path.startsWith(`${root}/`) ? path.slice(root.length + 1) : shortPath(path);
    return compactPath(relative);
  });
}

export function projectName(path: string | null): string {
  return path?.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path || "项目未记录";
}
