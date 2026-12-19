import { useCallback, useEffect, useEffectEvent, useMemo, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { LoaderCircle } from "lucide-react";
import Sidebar, { type Page } from "./components/Sidebar";
import ProjectList from "./components/ProjectList";
import HostSwitcher from "./components/HostSwitcher";
import AgentSwitcher from "./components/AgentSwitcher";
import RemoteHostStatusPanel from "./components/RemoteHostStatusPanel";
import SessionList from "./components/SessionList";
import SessionDetailView from "./components/SessionDetail";
import SessionDeleteDialog, { type SessionDeletion, type SessionDeleteTarget } from "./components/SessionDeleteDialog";
import EmptySessionCleanupDialog from "./components/EmptySessionCleanupDialog";
import BatchDeleteProgress from "./components/BatchDeleteProgress";
import TerminalActionsProvider from "./components/TerminalActionsProvider";
import ConfigPanel from "./components/ConfigPanel";
import UsagePanel from "./usage/UsagePanel";
import { findRequestSession } from "./usage/requestSession";
import type { RequestEvent } from "./usage/types";
import ConfirmDialog from "./components/ConfirmDialog";
import ResizableLayout from "./components/ResizableLayout";
import ReadDiagnostics from "./components/ReadDiagnostics";
import SettingsModal from "./components/SettingsModal";
import UiIcon from "./components/UiIcon";
import UpdateModal from "./components/UpdateModal";
import * as api from "./api";
import { useAppUpdater } from "./useAppUpdater";
import { canDeleteSession, isEmptySession, sessionKey } from "./utils";
import { useConversationSearch } from "./useConversationSearch";
import { useStableCallback } from "./useStableCallback";
import { searchRows } from "./sessionSearch";
import { catalogGroups } from "./sessionGroups";
import { QODER_CN, sessionAgentId, sessionAgents } from "./sessionSources";
import { useSessionCatalog, useSessionCounts } from "./useSessionCatalog";
import { useRemoteHosts } from "./useRemoteHosts";
import { catalogFilterFor, DEFAULT_CATALOG_FILTER } from "./catalogCache";
import { useUiPreference } from "./useUiPreference";
import type { SessionReading } from "./sessionContent";
import type { AgentInfo, CatalogFilter, ConfigActivity, ConversationSearchTarget, EmptySessionCandidate, HostId, SessionDeleteFailure, SessionDetail, SessionMeta } from "./types";

const NO_SESSIONS: SessionMeta[] = [];
const NO_AGENTS: AgentInfo[] = [];

// 目录预览的文件时间与最终统计口径不同。
const sessionContentStamp = (session: SessionMeta) => `${session.sizeBytes ?? ""}|${session.lastTs ?? ""}`;

const sameSearchTarget = (a: ConversationSearchTarget | null, b: ConversationSearchTarget | null) =>
  a === b || !!a && !!b && a.query === b.query && a.eventIndex === b.eventIndex
    && a.eventId === b.eventId && a.snippet === b.snippet && a.role === b.role;

type SessionOperation =
  | { kind: "confirmDelete"; request: SessionDeletion }
  | { kind: "previewEmpty"; agent: AgentInfo; project: string | null; scopeLabel: string }
  | { kind: "delete"; progress: { completed: number; total: number } | null }
  | { kind: "archive" };

type DeletionRequest = SessionDeletion | { mode: "empty"; agent: AgentInfo; sessions: EmptySessionCandidate[] };

export default function App() {
  const [page, setPage] = useState<Page>("sessions");
  const [toast, setToast] = useState<{ msg: string; error: boolean } | null>(null);
  const toastTimer = useRef<number | undefined>(undefined);
  const showToast = useCallback((msg: string, error = false) => {
    setToast({ msg, error });
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 3000);
  }, []);
  const onRemoteError = useCallback((msg: string) => showToast(msg, true), [showToast]);
  const remote = useRemoteHosts(onRemoteError);
  const { activeHost, enabledHosts, statuses, currentStatus, connectionId, hostConnected, showingRemoteStatus, showDisconnectBanner } = remote;
  const [terminalPreference] = useUiPreference("terminal");
  const [detectedAgents, setAgents] = useState<{ host: HostId; agents: AgentInfo[] } | null>(null);
  const agentsForHost = detectedAgents?.host === activeHost ? detectedAgents.agents : null;
  const agents = agentsForHost ?? NO_AGENTS;
  const [preferredAgents, setPreferredAgents] = useUiPreference("agents");
  const [selectedProject, setSelectedProject] = useState<string | null>(null);
  const [sidebarCollapsed, setSidebarCollapsed] = useUiPreference("sidebarCollapsed");
  const [search, setSearch] = useState("");
  const [loadedSession, setLoadedSession] = useState<{ detail: SessionDetail; reading: SessionReading } | null>(null);
  const detail = loadedSession?.detail ?? null;
  const [readRequest, setReadRequest] = useState<{ session: SessionMeta; pending: boolean; error: string | null } | null>(null);
  const [searchTarget, setSearchTarget] = useState<ConversationSearchTarget | null>(null);
  const [filter, setFilter] = useUiPreference("sessionList");
  const [requestReveal, setRequestReveal] = useState(DEFAULT_CATALOG_FILTER);
  const [configRefreshKey, setConfigRefreshKey] = useState(0);
  const [batchMode, setBatchMode] = useState(false);
  const [checkedSessionKeys, setCheckedSessionKeys] = useState<Set<string>>(new Set());
  const [expandedSessions, setExpandedSessions] = useState<Set<string>>(new Set());
  const [revealKey, setRevealKey] = useState<string | null>(null);
  const [operation, setOperation] = useState<SessionOperation | null>(null);
  const [batchFailures, setBatchFailures] = useState<SessionDeleteFailure[]>([]);
  const mutationRunning = useRef(false);
  const deleting = useRef(false);
  const deleteRun = useRef(0);
  const batchDeleteProgress = operation?.kind === "delete" ? operation.progress : null;
  const sessionActionsBusy = operation !== null;
  const detailRequestGeneration = useRef(0);
  const closeSessionDetail = useCallback(() => {
    detailRequestGeneration.current++;
    setLoadedSession(null);
    setReadRequest(null);
    setSearchTarget(null);
    setRevealKey(null);
  }, []);
  const [configActivity, setConfigActivity] = useState<ConfigActivity>({ dirty: false, busy: false });
  const configActivityRef = useRef(configActivity);
  const [configNavigation, setConfigNavigation] = useState<{ label: string; action: () => void } | null>(null);
  const onConfigActivity = useCallback((activity: ConfigActivity) => {
    configActivityRef.current = activity;
    setConfigActivity((current) => current.dirty === activity.dirty && current.busy === activity.busy ? current : activity);
  }, []);

  const [settingsOpen, setSettingsOpen] = useState(false);
  const closeSettings = useCallback(() => setSettingsOpen(false), []);

  const protectConfig = useCallback((action: () => void, label: string) => {
    const activity = configActivityRef.current;
    if (activity.busy) { showToast("请等待配置操作完成。", true); return; }
    if (activity.dirty) { setConfigNavigation({ label, action }); return; }
    action();
  }, [showToast]);

  const updater = useAppUpdater({
    blockedBySessionAction: sessionActionsBusy,
    configActivity,
    settingsOpen,
    closeSettings,
    protectConfig,
    showToast,
  });

  const openSettingsFromMenu = useEffectEvent(() => {
    if (!sessionActionsBusy && !configActivity.busy && !updater.installing && !document.querySelector('[aria-modal="true"]')) {
      setSettingsOpen(true);
    }
  });
  const openSettingsFromTerminal = useCallback(() => {
    if (!sessionActionsBusy && !configActivityRef.current.busy && !updater.installing) {
      setSettingsOpen(true);
    }
  }, [sessionActionsBusy, updater.installing]);

  const handleBeforeUnload = useEffectEvent((event: BeforeUnloadEvent) => {
    if (updater.installing || deleting.current || configActivity.dirty || configActivity.busy) {
      event.preventDefault(); event.returnValue = "";
    }
  });
  const handleConfigExitRequest = useEffectEvent(() => {
    if (updater.installing || deleting.current) return;
    if (configActivity.busy) { showToast("配置操作仍在进行，请稍后退出。", true); return; }
    const exit = () => { void api.confirmConfigExit().catch((e) => showToast(String(e), true)); };
    if (configActivity.dirty) {
      setSettingsOpen(false);
      updater.closeModal();
      setConfigNavigation({ label: "退出应用", action: exit });
    } else {
      exit();
    }
  });

  useEffect(() => {
    if (isTauri()) void api.setConfigGuard(configActivity).catch(() => showToast("暂时无法检查未保存的配置。", true));
  }, [configActivity, showToast]);

  useEffect(() => {
    const beforeUnload = (event: BeforeUnloadEvent) => handleBeforeUnload(event);
    window.addEventListener("beforeunload", beforeUnload);
    const unlistenExit = isTauri() ? listen("config-exit-requested", () => handleConfigExitRequest()) : null;
    const unlistenSettings = isTauri() ? listen("app-settings-requested", () => openSettingsFromMenu()) : null;
    return () => {
      window.removeEventListener("beforeunload", beforeUnload);
      void unlistenExit?.then((off) => off()).catch(() => {});
      void unlistenSettings?.then((off) => off()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (!hostConnected) return;
    let active = true;
    api
      .listAgents(activeHost)
      .then(list => { if (active) setAgents({ host: activeHost, agents: list }); })
      .catch((e) => {
        if (!active) return;
        setAgents(current => current?.host === activeHost ? current : { host: activeHost, agents: NO_AGENTS });
        showToast(String(e), true);
      });
    return () => { active = false; };
  }, [activeHost, hostConnected, connectionId, showToast]);

  const availableAgents = useMemo(() => agents.filter(agent => agent.installed), [agents]);
  const sessionOptions = useMemo(() => sessionAgents(availableAgents), [availableAgents]);
  const physicalAgent = availableAgents.find(agent => agent.id === preferredAgents.local) ?? availableAgents[0];
  const currentAgent = page === "sessions" && physicalAgent
    ? sessionOptions.find(agent => agent.id === sessionAgentId(physicalAgent.id)) : physicalAgent;
  const cnAgent = agents.find(agent => agent.id === QODER_CN);
  const detailAgent = detail?.meta.sourceId === QODER_CN ? cnAgent : currentAgent;
  const directoryAgent = page === "sessions" && detail ? detailAgent : physicalAgent;
  const selectedAgent = currentAgent?.id ?? null;
  const usageAgent = availableAgents.some(agent => agent.id === preferredAgents.usage) ? preferredAgents.usage : "all";
  const supportsArchivedSessions = currentAgent?.supportsArchivedSessions;
  const catalogFilter = useMemo(
    () => catalogFilterFor({
      includeEmpty: filter.includeEmpty || requestReveal.includeEmpty,
      includeArchived: filter.includeArchived || requestReveal.includeArchived,
    }, supportsArchivedSessions),
    [filter, requestReveal, supportsArchivedSessions],
  );
  const { includeArchived } = catalogFilter;
  const onWatchError = useCallback(() => showToast("会话可能无法自动更新。切回应用可重试。", true), [showToast]);
  const catalogActive = page === "sessions" && !showingRemoteStatus;
  const { cache: catalogCache, catalog, loading, refreshing, error: catalogError, refresh: refreshCatalog } = useSessionCatalog(
    activeHost, currentAgent, catalogFilter, catalogActive, sessionActionsBusy || batchMode || !hostConnected, onWatchError, connectionId,
  );
  const sessionCounts = useSessionCounts(activeHost, sessionOptions, filter, catalogCache, selectedAgent, catalogFilter);
  const [requestCounts, setRequestCounts] = useState<ReadonlyMap<string, number | null>>(() => new Map());
  const catalogWarnings = catalog.warnings;
  const batchBusy = loading || refreshing;

  const clearBatchSelection = () => {
    setCheckedSessionKeys(current => current.size ? new Set() : current);
    setBatchFailures(current => current.length ? [] : current);
  };

  const selectSessionScope = (project: string | null) => {
    clearBatchSelection();
    setBatchMode(false);
    closeSessionDetail();
    setSelectedProject(project);
  };

  const navigate = (next: Page) => {
    if (next === page || sessionActionsBusy || mutationRunning.current) return;
    protectConfig(() => {
      clearBatchSelection();
      setBatchMode(false);
      if (page === "usage") setRequestCounts(new Map());
      if (page === "sessions" && next === "config" && selectedAgent === "qoder" && detailAgent && detail) {
        setPreferredAgents(current => ({ ...current, local: detailAgent.id }));
      }
      setPage(next);
    }, "切换页面");
  };

  const changeSearch = (next: string) => {
    if (sessionActionsBusy || mutationRunning.current) return;
    clearBatchSelection();
    setSearch(next);
  };

  // 主机切换前同步清空视图，避免旧主机的正文或晚到响应出现在新主机下。
  const resetHostView = () => {
    closeSessionDetail();
    setSelectedProject(null);
    setSearch("");
    setBatchMode(false);
    clearBatchSelection();
    setExpandedSessions(new Set());
    setRequestReveal(DEFAULT_CATALOG_FILTER);
    setRequestCounts(new Map());
    setOperation(null);
  };

  const selectHost = (nextHost: HostId) => {
    if (nextHost === activeHost || sessionActionsBusy || mutationRunning.current) return;
    protectConfig(() => {
      resetHostView();
      remote.setActiveHost(nextHost);
    }, "切换主机");
  };

  const selectAgent = (id: string) => {
    if (sessionActionsBusy || mutationRunning.current || id === (page === "usage" ? usageAgent : selectedAgent)) return;
    const source = availableAgents.find(agent => (page === "sessions" ? sessionAgentId(agent.id) : agent.id) === id);
    if (!source && !(page === "usage" && id === "all")) return;
    protectConfig(() => {
      if (source && id !== selectedAgent) {
        selectSessionScope(null);
        setExpandedSessions(new Set());
        setRequestReveal(DEFAULT_CATALOG_FILTER);
      }
      setPreferredAgents(current => ({ local: source?.id ?? current.local, usage: source?.id ?? id }));
    }, "切换 Agent");
  };

  const selectProject = useStableCallback((dirName: string | null) => {
    if (sessionActionsBusy || mutationRunning.current) return;
    selectSessionScope(dirName);
  });

  const { groups: sidebarGroups, byGroup, hints: groupHints, projectlessKeys: hiddenPathKeys, tree, mixedQoder } = catalogGroups(catalog);
  const scopedSessions = selectedProject === null ? catalog.sessions : byGroup.get(selectedProject) ?? NO_SESSIONS;
  useEffect(() => {
    if (page !== "sessions" || loading || sessionActionsBusy || selectedProject === null || sidebarGroups.some((group) => group.dirName === selectedProject)) return;
    closeSessionDetail();
    setSelectedProject(null);
    setBatchMode(false);
    setCheckedSessionKeys(new Set());
  }, [sidebarGroups, selectedProject, loading, sessionActionsBusy, page, closeSessionDetail]);
  const query = search.trim();
  const scopeKey = JSON.stringify([activeHost, connectionId, selectedAgent, selectedProject, catalogFilter]);
  const contentSearch = useConversationSearch(activeHost, selectedAgent, query, scopeKey, scopedSessions, catalogActive && !loading);

  const scopeKeys = useMemo(() => new Set(scopedSessions.map(sessionKey)), [scopedSessions]);
  const activeRevealKey = !query && revealKey && scopeKeys.has(revealKey) ? revealKey : null;
  const expanded = useMemo(() => activeRevealKey
    ? new Set([...expandedSessions, ...tree.ancestors(activeRevealKey, scopeKeys)])
    : expandedSessions, [activeRevealKey, expandedSessions, tree, scopeKeys]);
  const sessionRows = useMemo(() => query ? searchRows(scopedSessions, query, contentSearch.hits) : tree.rows(scopedSessions, expanded),
    [tree, scopedSessions, expanded, query, contentSearch.hits]);
  const deletableKeys = useMemo(() => new Set(sessionRows.filter(row => canDeleteSession(currentAgent, row.session))
    .map(row => row.key)), [currentAgent, sessionRows]);

  useEffect(() => {
    if (!batchMode || batchBusy || !checkedSessionKeys.size) return;
    const remaining = [...checkedSessionKeys].filter(key => deletableKeys.has(key));
    if (remaining.length !== checkedSessionKeys.size) setCheckedSessionKeys(new Set(remaining));
  }, [batchMode, batchBusy, deletableKeys, checkedSessionKeys]);

  const selectedDetail = useMemo(() => {
    if (page !== "sessions" || !detail || !selectedAgent) return detail;
    const meta = catalogCache.withCurrentMetadata(selectedAgent, catalogFilter, detail.meta);
    return meta === detail.meta ? detail : { ...detail, meta };
  }, [catalog, catalogCache, catalogFilter, detail, selectedAgent, page]);

  const selectedSessionKey = detail ? sessionKey(detail.meta) : readRequest ? sessionKey(readRequest.session) : null;
  const hidingSessionKey = !query && selectedSessionKey && scopeKeys.has(selectedSessionKey)
    ? tree.ancestors(selectedSessionKey, scopeKeys).reverse().find(key => !expanded.has(key))
    : undefined;
  const parent = selectedDetail ? tree.parent(selectedDetail.meta) : undefined;

  const toggleChildren = (key: string) => {
    setRevealKey(null);
    const next = new Set(expanded);
    if (!next.delete(key)) next.add(key);
    setExpandedSessions(next);
  };

  const completeReveal = useCallback(() => {
    if (!activeRevealKey) return;
    setExpandedSessions(expanded);
    setRevealKey(key => key === activeRevealKey ? null : key);
  }, [activeRevealKey, expanded]);

  const openParentSession = useStableCallback(() => {
    if (!parent || !selectedAgent || sessionActionsBusy || mutationRunning.current) return;
    const key = sessionKey(parent);
    if (!scopeKeys.has(key)) selectSessionScope(null);
    changeSearch("");
    setRevealKey(key);
    void loadSession(selectedAgent, parent, { matchSearch: false });
  });

  const revealSelectedSession = useStableCallback(() => setRevealKey(selectedSessionKey));

  const changeFilter = (next: CatalogFilter) => {
    if (sessionActionsBusy || mutationRunning.current) return;
    clearBatchSelection();
    const changedEmpty = next.includeEmpty !== catalogFilter.includeEmpty;
    const changedArchived = supportsArchivedSessions && next.includeArchived !== catalogFilter.includeArchived;
    setRequestReveal(current => ({
      includeEmpty: !changedEmpty && current.includeEmpty,
      includeArchived: !changedArchived && current.includeArchived,
    }));
    setFilter({
      includeEmpty: changedEmpty ? next.includeEmpty : filter.includeEmpty,
      includeArchived: changedArchived ? next.includeArchived : filter.includeArchived,
    });
    if (changedArchived && !next.includeArchived && (selectedDetail?.meta ?? readRequest?.session)?.archived) closeSessionDetail();
  };

  const openSession = (session: SessionMeta, toggleSelection = false) => {
    if (!selectedAgent || sessionActionsBusy || mutationRunning.current
      || (toggleSelection && (batchBusy || !canDeleteSession(currentAgent, session)))) return;
    setRevealKey(query && session.subagent ? sessionKey(session) : null);
    if (toggleSelection) {
      const key = sessionKey(session);
      setCheckedSessionKeys(current => {
        const next = new Set(current);
        if (!next.delete(key)) next.add(key);
        return next;
      });
    }
    void loadSession(selectedAgent, session);
  };

  const reopenSession = useStableCallback(() => {
    if (selectedDetail) openSession(selectedDetail.meta);
  });

  // 若打开会话时目录统计尚未完成，首次完成时只建立基线。
  const detailContentVersion = useRef<{ key: string; stamp: string | null; refreshingStamp?: string } | null>(null);
  const loadSession = async (agentId: string, s: SessionMeta,
    { refreshStamp, matchSearch = true }: { refreshStamp?: string; matchSearch?: boolean } = {}) => {
    const generation = ++detailRequestGeneration.current;
    const key = sessionKey(s);
    const keep = page === "sessions" && agentId === selectedAgent && !!detail && sessionKey(detail.meta) === key;
    const refresh = refreshStamp !== undefined;
    const hit = refresh || !matchSearch || page !== "sessions" ? undefined : contentSearch.hits.get(key);
    const target = hit ? { ...hit, query } : null;
    if (!refresh) {
      const row = agentId === selectedAgent && page === "sessions" ? tree.byKey.get(key) : s;
      detailContentVersion.current = { key, stamp: row && !row.statsPending ? sessionContentStamp(row) : null };
      if (!keep) setLoadedSession(null);
      setReadRequest(current => ({
        session: s, pending: true,
        error: current && sessionKey(current.session) === key ? current.error : null,
      }));
    }
    try {
      const d = await api.readSession(s.sourceId ?? agentId, s.projectDir, s.sessionId, activeHost);
      if (generation !== detailRequestGeneration.current) return;
      catalogCache.setReadError(agentId, s, null);
      if (refresh) {
        detailContentVersion.current = { key, stamp: refreshStamp };
      } else {
        setReadRequest(null);
        if (page === "usage" && s.statsPending && isEmptySession(d.meta)) {
          setRequestReveal(current => ({ ...current, includeEmpty: true }));
        }
        // 保持定位对象稳定，避免刷新时跳回命中处。
        setSearchTarget(current => keep && sameSearchTarget(current, target) ? current : target);
      }
      setLoadedSession(current => ({
        detail: d,
        reading: keep && current ? current.reading : { expanded: new Map(), payloads: new Map() },
      }));
    } catch (e) {
      if (generation !== detailRequestGeneration.current) return;
      const error = String(e);
      if (refresh) {
        const known = detailContentVersion.current;
        if (known?.key === key) detailContentVersion.current = { key, stamp: known.stamp };
        return;
      }
      if (keep) {
        setReadRequest(null);
        showToast("刷新会话失败，已保留上次内容。", true);
        return;
      }
      catalogCache.setReadError(agentId, s, error);
      setReadRequest({ session: s, pending: false, error });
    }
  };

  const openRequestSession = async (event: RequestEvent, signal: AbortSignal) => {
    const agent = availableAgents.find(agent => agent.id === event.agent);
    if (!agent || page !== "usage" || sessionActionsBusy || mutationRunning.current) return;

    try {
      const scope = catalogFilterFor({ includeEmpty: true, includeArchived: true }, agent.supportsArchivedSessions);
      const view = sessionAgentId(agent.id);
      const source = await catalogCache.load(view, scope, api.nextCatalogGeneration());
      if (signal.aborted) return;
      const session = findRequestSession(source, event);
      if (!session) {
        showToast("未找到可打开的关联会话。", true);
        return;
      }
      selectSessionScope(null);
      setSearch("");
      setRequestReveal({ includeEmpty: !session.statsPending && isEmptySession(session), includeArchived: !!session.archived });
      if (agent.id !== selectedAgent) setExpandedSessions(new Set());
      if (session.subagent) setRevealKey(sessionKey(session));
      setPreferredAgents(current => ({ ...current, local: agent.id }));
      navigate("sessions");
      void loadSession(view, session);
    } catch (error) {
      if (!signal.aborted) showToast(`无法查找关联会话：${String(error)}`, true);
    }
  };

  // 确认会话文件有变化后再刷新，避免与目录统计同时读取大日志。
  useEffect(() => {
    if (page !== "sessions" || !detail || !selectedAgent || readRequest || sessionActionsBusy) return;
    const row = tree.byKey.get(sessionKey(detail.meta));
    if (!row || row.statsPending) return;
    const key = sessionKey(row);
    const stamp = sessionContentStamp(row);
    const known = detailContentVersion.current;
    if (known?.key !== key || known.stamp === null) {
      detailContentVersion.current = { key, stamp };
      return;
    }
    if (known.stamp === stamp || known.refreshingStamp === stamp) return;
    detailContentVersion.current = { ...known, refreshingStamp: stamp };
    void loadSession(selectedAgent, row, { refreshStamp: stamp });
  }, [tree, detail, readRequest, selectedAgent, sessionActionsBusy, page]);

  const toggleBatch = () => {
    if (sessionActionsBusy || batchBusy || mutationRunning.current) return;
    setBatchMode(!batchMode);
    clearBatchSelection();
  };

  const toggleAll = () => {
    if (sessionActionsBusy || batchBusy) return;
    const allSelected = [...deletableKeys].every(key => checkedSessionKeys.has(key));
    setCheckedSessionKeys(allSelected ? new Set() : new Set(deletableKeys));
  };

  const requestDeletion = (target: SessionDeleteTarget) => {
    if (!currentAgent || sessionActionsBusy || mutationRunning.current || !target.sessions.length
      || target.sessions.some(session => !canDeleteSession(currentAgent, session))) return;
    setOperation({ kind: "confirmDelete", request: { ...target, agent: currentAgent } });
  };

  const requestSessionDelete = useStableCallback((session: SessionMeta) => requestDeletion({ mode: "single", sessions: [session] }));

  const toggleSessionArchive = useStableCallback(async (session: SessionMeta) => {
    if (!currentAgent?.supportsArchive || sessionActionsBusy || mutationRunning.current) return;
    const archived = !session.archived;
    mutationRunning.current = true;
    setOperation({ kind: "archive" });
    try {
      const result = await api.setSessionArchived(currentAgent.id, session, archived, activeHost);
      const changed = result?.changed ?? [{ session, archived }];
      const targetKey = sessionKey(session);
      catalogCache.setArchived(currentAgent.id, changed.map(change => ({
        ...change,
        meta: sessionKey(change.session) === targetKey ? session : undefined,
      })));
      const selectedChange = changed.find(change => sessionKey(change.session) === selectedSessionKey);
      if (selectedChange) {
        const meta = tree.byKey.get(sessionKey(selectedChange.session));
        if (selectedChange.archived && !includeArchived) closeSessionDetail();
        else if (meta) void loadSession(currentAgent.id, { ...meta, archived: selectedChange.archived });
      }
      if (result?.error) throw new Error(result.error);
      showToast(archived ? "会话已归档" : "已取消归档");
    } catch (error) {
      showToast(String(error), true);
    } finally {
      mutationRunning.current = false;
      setOperation(null);
      refreshCatalog();
    }
  });

  const requestBatchDelete = () => {
    if (batchBusy) return;
    const selectedRows = sessionRows.filter(row => deletableKeys.has(row.key) && checkedSessionKeys.has(row.key));
    const selectedKeys = new Set(selectedRows.map(row => row.key));
    const roots = selectedRows.filter(row => !tree.ancestors(row.key).some(parent => selectedKeys.has(parent)));
    requestDeletion({ mode: "batch", sessions: roots.map(row => row.session) });
  };

  const requestEmptyCleanup = currentAgent?.supportsEmptySessionCleanup && currentAgent.deletePolicy !== "readOnly" ? () => {
    if (sessionActionsBusy || batchBusy || batchMode || query || mutationRunning.current) return;
    const scopeLabel = selectedProject === null ? "全部会话"
      : sidebarGroups.find(group => group.dirName === selectedProject)?.displayPath ?? selectedProject;
    setOperation({ kind: "previewEmpty", agent: currentAgent, project: selectedProject, scopeLabel });
  } : undefined;

  const executeDeletion = async (request: DeletionRequest) => {
    if (mutationRunning.current || !request.sessions.length) return;
    const { agent, sessions: targets, mode } = request;
    const batch = mode !== "single";
    const total = targets.length;
    const useNativeGuard = isTauri();
    mutationRunning.current = true;
    deleting.current = true;
    const run = ++deleteRun.current;
    setOperation({ kind: "delete", progress: batch ? { completed: 0, total } : null });
    try {
      if (useNativeGuard) {
        try { await api.setDeleteGuard(true); }
        catch (error) { showToast(`无法启用${batch ? "批量" : ""}删除保护：${String(error)}`, true); return; }
      }
      if (batch) setBatchFailures([]);
      // 进度经通道推送，可能晚于删除结果到达，只更新本次仍在进行的删除。
      const onProgress = (completed: number) => {
        if (batch && run === deleteRun.current) {
          setOperation(current => current?.kind === "delete" ? { kind: "delete", progress: { completed, total } } : current);
        }
      };
      const result = await (request.mode === "empty" ? api.deleteEmptySessions(agent.id, request.sessions, onProgress, activeHost)
        : api.deleteSessions(agent.id, targets, onProgress, activeHost))
        .catch(error => ({ removed: [], failures: targets.map(session => ({ session, error: String(error) })) }));
      const requested = new Map(targets.map(session => [sessionKey(session), session]));
      const failures = result.failures.flatMap(({ session, error }) => {
        const meta = requested.get(sessionKey(session));
        return meta ? [{ session: meta, error }] : [];
      });
      const removed = new Map(result.removed.map(session => [sessionKey(session), session]));
      if (removed.size) {
        if (selectedSessionKey && removed.has(selectedSessionKey)) closeSessionDetail();
        catalogCache.remove(agent.id, [...removed.values()]);
      }
      const toTrash = agent.deletePolicy === "trash";
      if (batch) {
        if (mode !== "empty") setCheckedSessionKeys(new Set(failures.map(({ session }) => sessionKey(session))));
        setBatchFailures(failures);
        const completed = removed.size
          ? `${removed.size} 个${mode === "empty" ? "空会话" : "会话"}${toTrash ? "已移入废纸篓" : "已删除"}`
          : "";
        const failed = failures.length ? mode === "empty" ? `${failures.length} 个空会话未清理` : `${failures.length} 项删除失败` : "";
        showToast([completed, failed].filter(Boolean).join("，"), failures.length > 0);
      } else if (failures.length) {
        showToast(failures[0].error, true);
      } else {
        showToast(toTrash ? "会话已移入废纸篓" : "会话已删除");
      }
      refreshCatalog();
    } finally {
      if (useNativeGuard) await api.setDeleteGuard(false)
        .catch(error => showToast(`无法解除删除保护：${String(error)}`, true));
      deleting.current = false;
      setOperation(null);
      mutationRunning.current = false;
    }
  };

  const setHostEnabled = (host: string, enabled: boolean) => {
    const apply = () => remote.toggleHostEnabled(host, enabled);
    if (enabled || host !== activeHost) apply();
    else protectConfig(() => { resetHostView(); apply(); }, "停用当前主机");
  };

  const remoteStatus = (showingRemoteStatus || showDisconnectBanner) && currentStatus ? (
    <RemoteHostStatusPanel
      layout={showingRemoteStatus ? "panel" : "banner"}
      status={currentStatus}
      busy={remote.actionBusy}
      onLogin={() => void remote.login(currentStatus.host, terminalPreference)}
      onCancelLogin={() => void remote.cancelLogin(currentStatus.host)}
      onRetry={() => remote.connect(currentStatus.host)}
    />
  ) : null;

  return <TerminalActionsProvider
    host={activeHost}
    onOpenSettings={openSettingsFromTerminal}
    toast={showToast}
  >
    <div className="app" inert={batchDeleteProgress !== null}>
      <ResizableLayout
        sidebarCollapsed={sidebarCollapsed}
        sidebar={<Sidebar
          collapsed={sidebarCollapsed}
          onToggle={() => setSidebarCollapsed(value => !value)}
          hostSwitcher={enabledHosts.length > 0 ? <HostSwitcher
            hosts={enabledHosts}
            value={activeHost}
            statuses={statuses}
            disabled={sessionActionsBusy || (page === "config" && configActivity.busy)}
            collapsed={sidebarCollapsed}
            onChange={selectHost}
          /> : undefined}
          agentSwitcher={<AgentSwitcher collapsed={sidebarCollapsed}
            agents={page === "sessions" ? sessionOptions : availableAgents} value={page === "usage" ? usageAgent : selectedAgent} allowAll={page === "usage" && !showingRemoteStatus}
            counts={page === "usage" ? requestCounts : page === "sessions" ? sessionCounts.counts : undefined}
            onOpen={page === "sessions" ? sessionCounts.refresh : undefined}
            placeholder={showingRemoteStatus ? "选择 Agent" : activeHost !== null ? "未找到 Agent 数据" : undefined}
            disabled={sessionActionsBusy || (page === "config" && configActivity.busy)} onChange={selectAgent} />}
          page={page}
          configAvailable={showingRemoteStatus || availableAgents.length > 0}
          navigationDisabled={sessionActionsBusy}
          onNavigate={navigate}
          updateAction={updater.sidebarAction}
          dataDir={activeHost === null && page !== "usage" && directoryAgent?.dataDir ? {
            agentName: directoryAgent.displayName,
            open: () => api.openDataDir(directoryAgent.id).catch((e) => showToast(`无法打开数据目录：${e}`, true)),
          } : undefined}
        >
          {page === "sessions" && !showingRemoteStatus && <ProjectList
            selectedAgent={selectedAgent}
            projects={sidebarGroups}
            selected={selectedProject}
            onSelect={selectProject}
            loading={loading}
            disabled={sessionActionsBusy}
            catalogIncomplete={!!catalogError || catalogWarnings.length > 0}
          />}
        </Sidebar>}
        sessionList={page === "sessions" && !showingRemoteStatus ? <SessionList
          host={activeHost}
          scopeKey={scopeKey}
          rows={sessionRows}
          expanded={expanded}
          onToggleChildren={toggleChildren}
          hidingSessionKey={hidingSessionKey}
          revealSessionKey={activeRevealKey}
          onRevealComplete={completeReveal}
          selectedSessionKey={selectedSessionKey}
          search={search}
          onSearch={changeSearch}
          onSelect={session => openSession(session, batchMode)}
          filter={catalogFilter}
          onFilterChange={changeFilter}
          batchMode={batchMode}
          agent={currentAgent}
          cnAgent={cnAgent}
          showCnBadge={mixedQoder}
          onRequestDelete={requestSessionDelete}
          onToggleArchive={toggleSessionArchive}
          toast={showToast}
          checkedSessionKeys={checkedSessionKeys}
          deletableKeys={deletableKeys}
          onToggleBatch={toggleBatch}
          onToggleAll={toggleAll}
          onDeleteSelected={requestBatchDelete}
          onCleanupEmpty={requestEmptyCleanup}
          disabled={sessionActionsBusy}
          loading={loading}
          refreshing={refreshing}
          loadError={catalogError}
          warnings={catalogWarnings}
          onRetryLoad={refreshCatalog}
          failures={batchFailures}
          searchHits={contentSearch.hits}
          searchPending={contentSearch.pending}
          searchSkipped={contentSearch.skipped}
          searchError={contentSearch.error}
          onRetrySearch={contentSearch.retry}
          showPaths={selectedProject === null}
          hiddenPathSessionKeys={hiddenPathKeys}
          displayRoots={groupHints}
        /> : undefined}
      >
        {remoteStatus}
        {showingRemoteStatus ? null : page === "config" ? (
          selectedAgent ? (
            <ConfigPanel
              key={JSON.stringify([activeHost, selectedAgent])}
              host={activeHost}
              agent={selectedAgent}
              displayName={currentAgent?.displayName ?? selectedAgent}
              refreshKey={configRefreshKey}
              connectionId={connectionId}
              onRetry={() => protectConfig(() => setConfigRefreshKey(key => key + 1), "重新读取配置")}
              toast={showToast}
              onActivityChange={onConfigActivity}
            />
          ) : <div className="placeholder">选择 Agent 以查看配置</div>
        ) : page === "usage" ? (
          agentsForHost === null ? <div className="placeholder">正在读取 Agent…</div>
            : <UsagePanel key={JSON.stringify(activeHost)} host={activeHost} agents={agents} agent={usageAgent} connectionId={connectionId} onRequestCounts={setRequestCounts} onOpenSession={openRequestSession} showToast={showToast} />
        ) : selectedDetail && detailAgent && loadedSession ? (
          <SessionDetailView
            host={activeHost}
            detail={selectedDetail}
            reading={loadedSession.reading}
            agent={detailAgent}
            onRequestDelete={requestSessionDelete}
            onToggleArchive={toggleSessionArchive}
            onOpenParent={parent ? openParentSession : undefined}
            onReveal={hidingSessionKey ? revealSelectedSession : undefined}
            actionsDisabled={sessionActionsBusy}
            toast={showToast}
            searchTarget={searchTarget?.query === query ? searchTarget : null}
            onRetryRead={reopenSession}
          />
        ) : readRequest ? (
          <div className="detail-read-state" aria-busy={readRequest.pending}>
            {readRequest.error ? <ReadDiagnostics
              title={/^stage: (parse_json|decode_utf8)$/m.test(readRequest.error) ? "无法解析会话正文" : "无法读取会话正文"}
              errors={[readRequest.error]}
              retry={() => void openSession(readRequest.session)}
              busy={readRequest.pending}
            /> : <p role="status">正在读取会话…</p>}
          </div>
        ) : (
          <div className="placeholder">选择会话以查看内容</div>
        )}
      </ResizableLayout>

      {settingsOpen && (
        <SettingsModal
          onClose={closeSettings}
          remoteHosts={{
            sshHosts: remote.sshHosts,
            sshHostsError: remote.sshHostsError,
            enabledHosts,
            refresh: remote.refreshSshHosts,
            setEnabled: setHostEnabled,
          }}
          updater={updater}
        />
      )}

      {updater.modal && (
        <UpdateModal updater={updater} onOpenError={msg => showToast(msg, true)} />
      )}

      {configNavigation && <ConfirmDialog title="放弃未保存的修改？" message={`${configNavigation.label}后，未保存的配置将丢失。`} confirmLabel="放弃修改" onCancel={() => setConfigNavigation(null)} onConfirm={() => {
        const action = configNavigation.action;
        setConfigNavigation(null); action();
      }} />}

      {operation?.kind === "confirmDelete" && <SessionDeleteDialog
        deletion={operation.request}
        onConfirm={() => void executeDeletion(operation.request)}
        onCancel={() => setOperation(current => current?.kind === "confirmDelete" ? null : current)}
      />}
      {operation?.kind === "previewEmpty" && <EmptySessionCleanupDialog
        host={activeHost}
        agent={operation.agent} project={operation.project} scopeLabel={operation.scopeLabel}
        onConfirm={sessions => void executeDeletion({ mode: "empty", agent: operation.agent, sessions })}
        onCancel={() => setOperation(current => current?.kind === "previewEmpty" ? null : current)}
      />}
      {batchDeleteProgress && <BatchDeleteProgress {...batchDeleteProgress} />}
      <div
        className={toast ? (toast.error ? "toast error" : "toast") : updater.showCheckProgress ? "toast toast-progress" : undefined}
        role="status"
        aria-live="polite"
        aria-atomic="true"
      >
        {toast ? toast.msg : updater.showCheckProgress ? (
          <>
            <UiIcon icon={LoaderCircle} size={14} className="spin" />
            <span>正在检查更新…</span>
          </>
        ) : null}
      </div>
    </div>
  </TerminalActionsProvider>;
}
