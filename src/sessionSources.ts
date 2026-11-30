import type { AgentInfo, Catalog, SessionMeta, SessionRef } from "./types";
import { compareTimestamps } from "./utils.ts";

export const QODER_CN = "qoder-cn";
export const sessionAgentId = (agent: string) => agent === QODER_CN ? "qoder" : agent;

/** 会话切换器按产品展示，配置和用量仍使用实际来源。 */
export function sessionAgents(installed: AgentInfo[]): AgentInfo[] {
  if (installed.some(agent => agent.id === "qoder")) return installed.filter(agent => agent.id !== QODER_CN);
  return installed.map(agent => agent.id === QODER_CN ? { ...agent, id: "qoder", displayName: "Qoder" } : agent);
}

export function sessionsBySource<T extends SessionRef>(view: string, sessions: T[]) {
  const groups = new Map<string, T[]>();
  for (const session of sessions) {
    const id = session.sourceId ?? view;
    const group = groups.get(id);
    if (group) group.push(session);
    else groups.set(id, [session]);
  }
  return groups;
}

export function sourceRef<T extends SessionRef>(sourceId: string, session: T): T {
  return sourceId === QODER_CN ? { ...session, sourceId } : session;
}

export function sourceSession(sourceId: string, session: SessionMeta): SessionMeta {
  if (sourceId !== QODER_CN) return session;
  const sub = session.subagent;
  return {
    ...session, sourceId,
    subagent: sub && {
      ...sub,
      parent: sub.parent && sourceRef(sourceId, sub.parent),
      projectOwner: sub.projectOwner && sourceRef(sourceId, sub.projectOwner),
    },
  };
}

export interface SourceCatalogs { revision?: number; sources: Record<string, Catalog> }

/** 先标记物理来源，再合并目录；父节点和项目归属引用也可能在两版间重名。 */
export function mergeSourceCatalogs({ revision, sources }: SourceCatalogs): Catalog {
  const sessionGroupHints: NonNullable<Catalog["sessionGroupHints"]> = [];
  const merged: Catalog = { revision, groupByProjectPath: true, sessions: [], projects: [], warnings: [], sessionGroupHints };
  const missing = new Set<string>();
  for (const [id, catalog] of Object.entries(sources)) {
    for (const row of catalog.sessions) merged.sessions.push(sourceSession(id, row));
    for (const project of catalog.projects) merged.projects.push(id === QODER_CN ? { ...project, sourceId: id } : project);
    for (const hint of catalog.sessionGroupHints ?? []) sessionGroupHints.push(sourceRef(id, hint));
    for (const path of catalog.missingProjectPaths ?? []) missing.add(path);
    merged.warnings.push(...catalog.warnings);
  }
  merged.missingProjectPaths = [...missing];
  merged.sessions.sort((a, b) => compareTimestamps(b.lastTs, a.lastTs));
  return merged;
}
