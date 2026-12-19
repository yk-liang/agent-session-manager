import { useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import * as api from "./api";
import { AutoRefreshScheduler } from "./autoRefresh";
import { AgentCatalogCache, catalogFilterFor, EMPTY_CATALOG, withoutEmptySessions } from "./catalogCache";
import { observeSessionChanges } from "./sessionWatch";
import type { AgentInfo, CatalogFilter, HostId } from "./types";

export function useSessionCounts(
  host: HostId,
  agents: AgentInfo[],
  filter: CatalogFilter,
  cache: AgentCatalogCache,
  activeAgent: string | null,
  activeFilter: CatalogFilter,
) {
  useSyncExternalStore(cache.subscribe, cache.countVersion);
  const scopes = agents.map(agent => ({ id: agent.id,
    filter: agent.id === activeAgent ? activeFilter : catalogFilterFor(filter, agent.supportsArchivedSessions) }));
  return {
    counts: new Map(scopes.map(({ id, filter }) => [id, cache.count(id, filter) ?? null] as const)),
    refresh() {
      for (const { id, filter } of scopes) {
        if (id !== activeAgent) void cache.refreshCount(id, filter, () => api.countSessions(id, filter, host));
      }
    },
  };
}

/** 每台主机一份目录缓存，切回之前的主机时立即显示上次的列表。 */
function hostCache(caches: Map<HostId, AgentCatalogCache>, host: HostId) {
  let cache = caches.get(host);
  if (!cache) {
    cache = new AgentCatalogCache((agent, includeArchived, generation, revision) => api.catalog(agent, includeArchived, generation, revision, host));
    caches.set(host, cache);
  }
  return cache;
}

export function useSessionCatalog(
  host: HostId,
  agent: AgentInfo | undefined,
  { includeEmpty, includeArchived }: CatalogFilter,
  active: boolean,
  blocked: boolean,
  onWatchError: (error: string) => void,
  connectionId: number,
) {
  const [caches] = useState(() => new Map<HostId, AgentCatalogCache>());
  const cache = hostCache(caches, host);
  const [refreshKey, setRefreshKey] = useState(0);
  const scope = useMemo(() => ({ host, agent, includeArchived }), [host, agent, includeArchived]);
  const fullCatalog = useSyncExternalStore(cache.subscribe,
    () => active && agent ? cache.latest(agent.id, includeArchived) : undefined) ?? EMPTY_CATALOG;
  const [status, setStatus] = useState<{ scope: typeof scope; refreshing: boolean; error: string | null }>();
  const scheduler = useRef<AutoRefreshScheduler | null>(null);
  const blockedRef = useRef(blocked);
  blockedRef.current = blocked;

  useEffect(() => {
    if (!scope.agent || !active) return;
    const { id } = scope.agent;
    const { host: targetHost, includeArchived } = scope;
    let disposed = false;
    const autoRefresh = new AutoRefreshScheduler(reload);
    scheduler.current = autoRefresh;
    autoRefresh.setBlocked(blockedRef.current);

    async function reload() {
      const generation = api.nextCatalogGeneration();
      autoRefresh.setBusy(true);
      setStatus({ scope, refreshing: true, error: null });
      try {
        const catalog = await cache.load(id, includeArchived, generation);
        if (disposed) return;
        setStatus({ scope, refreshing: false, error: null });
        if (catalog.sessions.some(session => session.statsPending)) {
          await cache.refine(id, includeArchived, async revision => {
            const refined = await api.refineCatalog(id, includeArchived, generation, revision, targetHost);
            if (disposed) return null;
            if (blockedRef.current) {
              autoRefresh.request("focus");
              return null;
            }
            return refined;
          }).catch(() => {});
        }
      } catch (error) {
        if (!disposed) setStatus({ scope, refreshing: false, error: String(error) });
      } finally {
        autoRefresh.setBusy(false);
      }
    }

    const stopObserving = observeSessionChanges(targetHost, id, autoRefresh, onWatchError, reload);
    return () => {
      disposed = true;
      void api.cancelCatalog(targetHost).catch(() => {});
      autoRefresh.dispose();
      stopObserving();
      scheduler.current = null;
    };
  }, [active, cache, onWatchError, refreshKey, connectionId, scope]);

  useEffect(() => { scheduler.current?.setBlocked(blocked); }, [blocked]);

  const current = status?.scope === scope ? status : undefined;
  const error = current?.error ?? null;
  return {
    cache,
    fullCatalog,
    catalog: includeEmpty ? fullCatalog : withoutEmptySessions(fullCatalog),
    loading: active && !!agent && !cache.peek(agent.id, includeArchived) && !error,
    refreshing: active && (current?.refreshing ?? false),
    error,
    refresh: () => setRefreshKey(key => key + 1),
  };
}
