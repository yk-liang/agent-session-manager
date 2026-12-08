import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import * as api from "./api";
import type { TerminalPreference } from "./terminal";
import type { HostId, RemoteHostStatus } from "./types";
import { useUiPreference } from "./useUiPreference";

/** 远端事件一律包装为 `{ host, payload }`；本机事件原样透传。 */
export function unwrapHostEvent<T>(raw: unknown): { host: HostId; payload: T } {
  if (raw !== null && typeof raw === "object" && !Array.isArray(raw)) {
    const rec = raw as Record<string, unknown>;
    if (typeof rec.host === "string" && "payload" in rec && Object.keys(rec).length === 2) {
      return { host: rec.host, payload: rec.payload as T };
    }
  }
  return { host: null, payload: raw as T };
}

/** 断线后 lastConnectionId 仍保留上次连上的编号：据此显示断线横幅而非首连面板，并在重连后刷新数据。 */
type HostEntry = { status: RemoteHostStatus; lastConnectionId: number };

export function useRemoteHosts(onError: (message: string) => void) {
  const [preferredHost, setPreferredHost] = useUiPreference("host");
  const [enabledHosts, setEnabledHosts] = useUiPreference("enabledRemoteHosts");
  const [sshHosts, setSshHosts] = useState<string[] | null>(null);
  const [sshHostsError, setSshHostsError] = useState<string | null>(null);
  const [hosts, setHosts] = useState<ReadonlyMap<string, HostEntry>>(() => new Map());
  const [busyHost, setBusyHost] = useState<string | null>(null);
  const hostsRef = useRef(hosts);
  hostsRef.current = hosts;
  const sshHostsRef = useRef(sshHosts);
  sshHostsRef.current = sshHosts;

  const activeHost: HostId = preferredHost !== null && enabledHosts.includes(preferredHost) ? preferredHost : null;
  const statuses = useMemo(() => new Map([...hosts].map(([host, entry]) => [host, entry.status])), [hosts]);

  const applyStatus = useCallback((status: RemoteHostStatus) => {
    setHosts(current => {
      const lastConnectionId = status.state === "connected" && status.connectionId !== undefined
        ? status.connectionId
        : current.get(status.host)?.lastConnectionId ?? 0;
      return new Map(current).set(status.host, { status, lastConnectionId });
    });
  }, []);

  // 先订阅事件再读取初始状态，避免漏掉两者之间的变化。
  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    const unlisten = listen<RemoteHostStatus>("remote-host-status", ({ payload }) => { if (active) applyStatus(payload); });
    void unlisten.catch(() => null)
      .then(() => api.remoteHostStatuses())
      .then(list => { if (active) list.forEach(applyStatus); })
      .catch(() => {});
    return () => { active = false; void unlisten.then(off => off()).catch(() => {}); };
  }, [applyStatus]);

  const refreshSshHosts = useCallback(async () => {
    try {
      setSshHosts(await api.listSshHosts());
      setSshHostsError(null);
    } catch (error) {
      setSshHosts([]);
      setSshHostsError(String(error));
    }
  }, []);

  const toggleHostEnabled = useCallback((host: string, enabled: boolean) => {
    setEnabledHosts(current => {
      const next = new Set(current);
      if (enabled) next.add(host); else next.delete(host);
      // 与 ~/.ssh/config 中的顺序一致。
      const rank = new Map((sshHostsRef.current ?? []).map((name, index) => [name, index]));
      return [...next].sort((a, b) => (rank.get(a) ?? Number.MAX_SAFE_INTEGER) - (rank.get(b) ?? Number.MAX_SAFE_INTEGER));
    });
    if (enabled) return;
    if (preferredHost === host) setPreferredHost(null);
    setHosts(current => {
      const next = new Map(current);
      next.delete(host);
      return next;
    });
    void api.disconnectRemoteHost(host).catch(() => {});
  }, [preferredHost, setEnabledHosts, setPreferredHost]);

  const connect = useCallback((host: string) => {
    api.connectRemoteHost(host).catch(error => onError(String(error)));
  }, [onError]);

  const withBusy = useCallback(async (host: string, task: () => Promise<unknown>) => {
    setBusyHost(host);
    try { await task(); } catch (error) { onError(String(error)); }
    finally { setBusyHost(current => current === host ? null : current); }
  }, [onError]);
  const login = useCallback((host: string, terminal: TerminalPreference) => withBusy(host, () => api.loginRemoteHost(host, terminal)), [withBusy]);
  const cancelLogin = useCallback((host: string) => withBusy(host, () => api.cancelRemoteLogin(host)), [withBusy]);

  // 切换到尚未连接的已启用主机时自动发起连接。
  useEffect(() => {
    if (activeHost !== null && (hostsRef.current.get(activeHost)?.status.state ?? "idle") === "idle") connect(activeHost);
  }, [activeHost, connect]);

  const entry = activeHost === null ? undefined : hosts.get(activeHost);
  const connectionId = entry?.lastConnectionId ?? 0;
  const currentStatus: RemoteHostStatus | null = activeHost === null ? null
    : entry?.status ?? { host: activeHost, state: "idle", reconnecting: false };
  const hostConnected = activeHost === null || currentStatus?.state === "connected";

  return {
    sshHosts, sshHostsError, enabledHosts, statuses, activeHost, currentStatus, connectionId, hostConnected,
    showingRemoteStatus: activeHost !== null && connectionId === 0,
    showDisconnectBanner: activeHost !== null && connectionId > 0 && !hostConnected,
    actionBusy: activeHost !== null && busyHost === activeHost,
    setActiveHost: setPreferredHost,
    refreshSshHosts, toggleHostEnabled, connect, login, cancelLogin,
  };
}
