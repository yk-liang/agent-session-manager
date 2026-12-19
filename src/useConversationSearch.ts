import { useEffect, useMemo, useRef, useState } from "react";
import * as api from "./api";
import { sessionKey } from "./utils";
import type { ConversationSearchHit, HostId, SessionMeta } from "./types";

type SearchHits = ReadonlyMap<string, ConversationSearchHit>;

const NO_HITS: SearchHits = new Map();
const hitsByKey = (hits: ConversationSearchHit[]): SearchHits => new Map(hits.map(hit => [sessionKey(hit), hit]));

/** 范围（`scopeKey`）、关键词变化或停用后，原有结果立即失效。 */
export function useConversationSearch(
  host: HostId,
  agent: string | null,
  query: string,
  scopeKey: string,
  sessions: SessionMeta[],
  enabled: boolean,
) {
  const [retryKey, setRetryKey] = useState(0);
  const active = enabled && !!agent && !!query && sessions.length > 0;
  const search = useMemo(() => ({ host, agent, query, scopeKey, retryKey, active }),
    [host, agent, query, scopeKey, retryKey, active]);
  const [state, setState] = useState<{
    search: typeof search;
    /** 最终结果对应的目录；null 表示只有预览。 */
    sessions: SessionMeta[] | null;
    hits: SearchHits;
    skipped: number;
    error: string | null;
  } | null>(null);
  const latestSessions = useRef(sessions);
  const refresh = useRef<(() => void) | null>(null);

  useEffect(() => {
    latestSessions.current = sessions;
    refresh.current?.();
  }, [sessions]);

  useEffect(() => {
    const { host, agent, query, active } = search;
    if (!active || !agent) return;
    const abort = new AbortController();
    let timer: number | undefined;
    let scheduled = false;
    let started = false;

    // 搜索期间目录再次刷新时不中断，完成后只对最新目录补查一次。
    const run = async () => {
      started = true;
      let targets: SessionMeta[];
      do {
        targets = latestSessions.current;
        const showPreview = (hits: ConversationSearchHit[]) => setState(current =>
          current?.search === search && current.sessions ? current
            : { search, sessions: null, hits: hitsByKey(hits), skipped: 0, error: null });
        const failed = (error: string) => ({ hits: NO_HITS, skipped: 0, error });
        const outcome = await api.searchConversations(agent, query, targets, showPreview, abort.signal, host).then(
          result => result.cancelled ? failed("搜索已取消，请重试")
            : { hits: hitsByKey(result.hits), skipped: result.skipped, error: null },
          error => failed(String(error)),
        );
        if (abort.signal.aborted) return;
        setState({ search, sessions: targets, ...outcome });
      } while (targets !== latestSessions.current);
      scheduled = false;
    };
    const schedule = (delay: number) => {
      if (scheduled) return;
      scheduled = true;
      timer = window.setTimeout(() => void run(), delay);
    };
    refresh.current = () => schedule(0);
    schedule(150);
    return () => {
      refresh.current = null;
      abort.abort();
      window.clearTimeout(timer);
      if (started) void api.cancelConversationSearch(host).catch(() => {});
    };
  }, [search]);

  const current = state?.search === search ? state : null;
  const finished = current?.sessions === sessions ? current : null;
  return {
    retry: () => setRetryKey(key => key + 1),
    hits: current?.hits ?? NO_HITS,
    pending: active && !finished,
    skipped: finished?.skipped ?? 0,
    error: finished?.error ?? null,
  };
}
