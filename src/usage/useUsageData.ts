import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import * as api from "../api";
import type { HostId } from "../types";
import { unwrapHostEvent } from "../useRemoteHosts";
import { dateKey } from "./range";
import type { UsageSummary, UsageSummaryQuery, UsageSyncState } from "./types";

const summaries = new Map<string, UsageSummary>();

export function useUsageDate() {
  const [now, setNow] = useState(() => new Date());
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout>;
    const update = () => {
      const current = new Date();
      setNow(current);
      const midnight = new Date(
        current.getFullYear(),
        current.getMonth(),
        current.getDate() + 1,
      );
      timer = setTimeout(update, midnight.getTime() - current.getTime() + 50);
    };
    update();
    const focus = () => {
      clearTimeout(timer);
      update();
    };
    window.addEventListener("focus", focus);
    return () => {
      clearTimeout(timer);
      window.removeEventListener("focus", focus);
    };
  }, []);

  return now;
}

export function useUsageSync(host: HostId, connectionId: number) {
  const [syncStatus, setSyncStatus] = useState<UsageSyncState | null>(null);
  const [connectionFailed, setConnectionFailed] = useState(false);
  const [pricingRevision, setPricingRevision] = useState(0);
  const updateStatus = useCallback((status: UsageSyncState) => {
    setSyncStatus(current => !current || status.sequence >= current.sequence ? status : current);
    setConnectionFailed(false);
  }, []);
  const onPricingChanged = useCallback((revision: number) => {
    if (Number.isFinite(revision)) setPricingRevision(current => Math.max(current, revision));
  }, []);

  useEffect(() => {
    let active = true;
    let poll: ReturnType<typeof setTimeout> | undefined;
    const update = (status: UsageSyncState) => {
      if (active) updateStatus(status);
    };

    const readStatus = async (repeat: boolean) => {
      if (!active) return;
      try {
        update(await api.usageSyncStatus(host));
      } catch {
        if (active) setConnectionFailed(true);
      }
      if (active && repeat) poll = setTimeout(() => void readStatus(true), 5000);
    };

    const status = listen<unknown>("usage-sync-status", ({ payload: raw }) => {
      const { host: eventHost, payload } = unwrapHostEvent<UsageSyncState>(raw);
      if (eventHost === host) update(payload);
    });
    const pricing = listen<unknown>("usage-pricing-updated", ({ payload: raw }) => {
      const { host: eventHost, payload } = unwrapHostEvent<number>(raw);
      if (active && eventHost === host) onPricingChanged(payload);
    }).catch(() => null);
    void status.then(() => readStatus(false), () => readStatus(true));

    return () => {
      active = false;
      clearTimeout(poll);
      void status.then(unlisten => unlisten()).catch(() => {});
      void pricing.then(unlisten => unlisten?.()).catch(() => {});
    };
  }, [host, connectionId, onPricingChanged, updateStatus]);

  const checkUsage = () => {
    void api.checkUsageNow(host).catch(() => setConnectionFailed(true));
  };
  const recollectUsage = (agent: string) => {
    void api.recollectUsage(agent, host).then(updateStatus, () => setConnectionFailed(true));
  };
  return {
    syncStatus, syncUnavailable: connectionFailed || syncStatus?.unavailable === true,
    pricingRevision, onPricingChanged, checkUsage, recollectUsage,
  };
}

export function useUsageSummary(
  host: HostId,
  query: UsageSummaryQuery,
  eventsRevision: number,
  pricingRevision: number,
  connectionId: number,
) {
  const [summaryRequest, setSummaryRequest] = useState<{ key: string; loading: boolean; error?: string }>();
  const [queryRetry, setQueryRetry] = useState(0);
  const queryKey = JSON.stringify(query);
  const cacheKey = JSON.stringify([host, queryKey]);
  const summary = summaries.get(cacheKey) ?? null;
  const queryLoading = summaryRequest?.key !== cacheKey || summaryRequest.loading;
  const queryError = summaryRequest?.key === cacheKey ? summaryRequest.error : undefined;

  useEffect(() => {
    let disposed = false;
    setSummaryRequest({ key: cacheKey, loading: true });
    const generation = api.nextSummaryGeneration();
    void api
      .readUsageSummary(JSON.parse(queryKey) as UsageSummaryQuery, generation, host)
      .then(value => {
        if (disposed) return;
        const normalized = {
          ...value,
          rows: value.rows.map(row => ({
            ...row,
            date: row.bucketStart == null ? row.date : dateKey(new Date(row.bucketStart)),
          })),
        };
        summaries.set(cacheKey, normalized);
        while (summaries.size > 8) summaries.delete(summaries.keys().next().value!);
        setSummaryRequest({ key: cacheKey, loading: false });
      })
      .catch(error => {
        if (!disposed) {
          setSummaryRequest({ key: cacheKey, loading: false, error: String(error) });
        }
      });
    return () => {
      disposed = true;
      void api.cancelUsageSummary(host).catch(() => {});
    };
  }, [host, queryKey, cacheKey, eventsRevision, pricingRevision, queryRetry, connectionId]);

  return { summary, queryLoading, queryError, retrySummary: () => setQueryRetry(value => value + 1) };
}
