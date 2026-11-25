import type { Catalog, Project, SessionMeta } from "./types";
import { compareTimestamps, sessionKey, sourceProjectKey } from "./utils.ts";
import { QODER_CN } from "./sessionSources.ts";
import { sessionTree } from "./sessionTree.ts";

export const PROJECTLESS_GROUP = "group:projectless";
export interface SessionGroup extends Project {
  projectless: boolean;
  missing: boolean;
}

function buildCatalogGroups(catalog: Catalog) {
  const projectlessIds = new Set(catalog.projectlessSessionIds);
  const hints = new Map(catalog.sessionGroupHints?.map(hint => [sessionKey(hint), hint.root]));
  const tree = sessionTree(catalog.sessions);
  const mixedQoder = catalog.sessions.some(s => s.sourceId === QODER_CN) && catalog.sessions.some(s => !s.sourceId);
  const regroup = catalog.groupByProjectPath || projectlessIds.size > 0 || hints.size > 0 || catalog.sessions.some(session => session.subagent);
  const paths = new Map(catalog.projects.map(project => [sourceProjectKey(project.dirName, project.sourceId), project.displayPath]));
  const missingPaths = new Set(catalog.missingProjectPaths);
  const byGroup = new Map<string, SessionMeta[]>();
  const projectlessKeys = new Set<string>();
  const groups = new Map<string, SessionGroup>();

  for (const session of catalog.sessions) {
    const key = sessionKey(session);
    const projectOwner = session.subagent?.projectOwner ?? session;
    const sourcePath = paths.get(sourceProjectKey(projectOwner.projectDir, projectOwner.sourceId));
    const hint = hints.get(sessionKey(projectOwner));
    // 两版共享实际项目根目录；编码目录名相同但路径不同的记录各自归组。
    const root = hint === undefined && catalog.groupByProjectPath ? sourcePath : hint;
    const projectless = root === null || root === undefined && projectlessIds.has(projectOwner.sessionId);
    const dirName = projectless ? PROJECTLESS_GROUP : root === undefined ? projectOwner.projectDir : `group:root:${root}`;
    const rows = byGroup.get(dirName);
    if (rows) rows.push(session);
    else byGroup.set(dirName, [session]);
    if (projectless) projectlessKeys.add(key);
    if (!regroup) continue;

    const group = groups.get(dirName);
    if (!group) {
      const displayPath = projectless ? "未归属项目" : root ?? sourcePath ?? projectOwner.cwd ?? projectOwner.projectDir;
      groups.set(dirName, {
        dirName, displayPath, projectless, missing: !projectless && missingPaths.has(displayPath),
        sessionCount: 1, lastActivity: session.lastTs,
      });
      continue;
    }
    group.sessionCount++;
    if (compareTimestamps(session.lastTs, group.lastActivity) > 0) group.lastActivity = session.lastTs;
  }

  return {
    groups: regroup ? [...groups.values()].sort((a, b) => Number(b.projectless) - Number(a.projectless)
      || compareTimestamps(b.lastActivity, a.lastActivity))
      : catalog.projects.map(project => ({ ...project, projectless: false, missing: missingPaths.has(project.displayPath) })),
    byGroup, hints, projectlessKeys, tree, mixedQoder,
  };
}

const catalogGroupCache = new WeakMap<Catalog, ReturnType<typeof buildCatalogGroups>>();

export function catalogGroups(catalog: Catalog) {
  let view = catalogGroupCache.get(catalog);
  if (!view) {
    view = buildCatalogGroups(catalog);
    catalogGroupCache.set(catalog, view);
  }
  return view;
}
