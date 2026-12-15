import type { SessionListRow } from "./sessionTree";
import type { SessionMeta } from "./types";
import { displaySessionId, sessionKey } from "./utils";

interface SearchableRow {
  row: SessionListRow;
  metadata: string;
}

const searchableRowCache = new WeakMap<SessionMeta[], SearchableRow[]>();

/** 目录中的会话数组不可变，行和小写元数据只需生成一次，不随每次按键重建。 */
function searchableRows(sessions: SessionMeta[]) {
  let rows = searchableRowCache.get(sessions);
  if (!rows) {
    rows = sessions.map(session => ({
      row: { session, key: sessionKey(session), depth: 0, childCount: 0, guides: [] },
      metadata: [session.title, displaySessionId(session), session.cwd, session.model, session.codex?.source, session.codex?.threadSource]
        .filter(Boolean).join("\n").toLowerCase(),
    }));
    searchableRowCache.set(sessions, rows);
  }
  return rows;
}

/** 元数据或正文命中的会话，按原有顺序平铺显示。 */
export function searchRows(sessions: SessionMeta[], query: string, hits: ReadonlyMap<string, unknown>): SessionListRow[] {
  const needle = query.toLowerCase();
  return searchableRows(sessions)
    .filter(({ row, metadata }) => hits.has(row.key) || metadata.includes(needle))
    .map(({ row }) => row);
}
