import { Channel, invoke } from "@tauri-apps/api/core";
import { mergeSourceCatalogs, sessionsBySource, sourceRef, sourceSession, type SourceCatalogs } from "./sessionSources";
import type { TerminalApp, TerminalOptions, TerminalPreference } from "./terminal";
import type {
  AgentInfo,
  Catalog,
  CatalogFilter,
  CurrentConfig,
  ProfileSummary,
  SessionDetail,
  ConfigWorkspace,
  ConfigValidation,
  ConfigChangeKind,
  ConfigChangePreview,
  ConfigActivity,
  ConversationSearchResult,
  SessionMeta,
  SessionRef,
} from "./types";

export const listAgents = () => invoke<AgentInfo[]>("list_agents");
export const countSessions = (agent: string, filter: CatalogFilter) =>
  invoke<number | null>("count_sessions", { agent, ...filter, groupEditions: agent === "qoder" });
export const openDataDir = (agent: string) => invoke<void>("open_data_dir", { agent });

export const usageSyncStatus = () => invoke<import("./usage/types").UsageSyncState>("usage_sync_status");
export const checkUsageNow = () => invoke<void>("check_usage_now");
export const recollectUsage = (agent: string) => invoke<import("./usage/types").UsageSyncState>("recollect_usage", { agent });
let summaryGeneration = Date.now();
export const nextSummaryGeneration = () => ++summaryGeneration;
export const readUsageSummary = (query: import("./usage/types").UsageSummaryQuery, generation: number) => invoke<import("./usage/types").UsageSummary>("read_usage_summary", { query, generation });
export const cancelUsageSummary = () => invoke<void>("cancel_usage_summary", { generation: nextSummaryGeneration() });
let eventGeneration = Date.now();
export const nextEventGeneration = () => ++eventGeneration;
export const readRequestEvents = (query: import("./usage/types").EventQuery, generation: number) =>
  invoke<import("./usage/types").EventPage>("read_request_events", { query, generation });
export const cancelRequestEvents = () => invoke<void>("cancel_request_events", { generation: nextEventGeneration() });
export const clearOrphanRequests = (agents: string[], olderThanDays: number | null) =>
  invoke<number>("clear_orphan_requests", { query: { agents, olderThanDays } });
export const getModelPrices = (agent?: string) =>
  invoke<import("./usage/types").ModelPricesResponse>("get_model_prices", {
    agent: agent && agent !== "all" ? agent : null,
  });
export const setCustomPrice = (input: import("./usage/types").CustomPriceInput) =>
  invoke<import("./usage/types").PricingCatalogStatus>("set_custom_price", { input });
export const deleteCustomPrice = (model: string) =>
  invoke<import("./usage/types").PricingCatalogStatus>("delete_custom_price", { model });
export const refreshReferencePrices = () =>
  invoke<import("./usage/types").PricingCatalogStatus>("refresh_reference_prices");
export const searchReferencePrices = (query: string, limit = 30) =>
  invoke<import("./usage/types").ReferenceSearchItem[]>("search_reference_prices", { query, limit });

export async function catalog(agent: string, filter: CatalogFilter, generation: number, revision?: number) {
  const view = await invoke<Catalog | SourceCatalogs | null>("catalog", { agent, ...filter, generation, revision, groupEditions: agent === "qoder" });
  return view && "sources" in view ? mergeSourceCatalogs(view) : view;
}

let catalogGeneration = Date.now();
export const nextCatalogGeneration = () => ++catalogGeneration;
export const refineCatalog = (agent: string, filter: CatalogFilter, generation: number, revision?: number) =>
  invoke<Catalog | null>("refine_catalog", { agent, ...filter, generation, revision });
export const cancelCatalog = () =>
  invoke<void>("cancel_catalog", { generation: nextCatalogGeneration() });
export const readToolPayload = (token: string) => invoke<import("./types").ContentBlock>("read_tool_payload", { token });

export const watchSessions = (agent: string | null, generation: number) =>
  invoke<void>("watch_sessions", { agent, generation });

export async function readSession(agent: string, projectDir: string, sessionId: string) {
  const detail = await invoke<SessionDetail>("read_session", { agent, projectDir, sessionId, view: true });
  return { ...detail, meta: sourceSession(agent, detail.meta) };
}

const rawRefs = (sessions: SessionRef[]) => sessions.map(({ projectDir, sessionId }) => ({ projectDir, sessionId }));

export async function searchConversations(view: string, query: string, sessions: SessionMeta[], signal: AbortSignal) {
  const results: ConversationSearchResult = { hits: [], skipped: 0, cancelled: false };
  for (const [agent, targets] of sessionsBySource(view, sessions)) {
    // 后端一次只处理一个搜索。切换关键词后，旧请求不能再启动下一来源、取消新搜索。
    if (signal.aborted) { results.cancelled = true; break; }
    const result = await invoke<ConversationSearchResult>("search_conversations", { agent, query, targets: rawRefs(targets) });
    if (result.cancelled) { results.cancelled = true; break; }
    results.skipped += result.skipped;
    for (const hit of result.hits) results.hits.push(sourceRef(agent, hit));
  }
  return results;
}

export const cancelConversationSearch = () => invoke<void>("cancel_conversation_search");

type DeleteResult = { removed: SessionRef[]; failures: { session: SessionRef; error: string }[] };

/** 各来源分批持有用量账本写锁；即使下一批失败，也保留已完成来源的结果。 */
export async function deleteSessions(view: string, sessions: SessionRef[], onProgress: (settled: number) => void) {
  const result: DeleteResult = { removed: [], failures: [] };
  let completed = 0;
  for (const [agent, targets] of sessionsBySource(view, sessions)) {
    const offset = completed;
    let settled = false;
    try {
      const batch = await invoke<DeleteResult>("delete_sessions", {
        agent, sessions: rawRefs(targets),
        progress: new Channel<number>(count => { if (!settled) onProgress(offset + count); }),
      });
      for (const session of batch.removed) result.removed.push(sourceRef(agent, session));
      for (const failure of batch.failures) result.failures.push({ ...failure, session: sourceRef(agent, failure.session) });
    } catch (error) {
      for (const session of targets) result.failures.push({ session, error: String(error) });
    } finally {
      settled = true;
      completed += targets.length;
      onProgress(completed);
    }
  }
  return result;
}

export const setSessionArchived = (agent: string, session: SessionMeta, archived: boolean) =>
  invoke<{ changed: { session: SessionRef; archived: boolean }[]; error: string | null } | null>("set_session_archived",
    { agent, projectDir: session.projectDir, sessionId: session.sessionId, archived });

export const resumeCommand = (agent: string, sessionId: string, fork = false) =>
  invoke<string | null>("resume_command", { agent, sessionId, fork });

export const resumeInTerminal = (
  agent: string,
  sessionId: string,
  cwd?: string,
  fork = false,
  terminal: TerminalPreference = "auto",
) =>
  invoke<TerminalApp>("resume_in_terminal", {
    agent,
    sessionId,
    cwd: cwd ?? null,
    fork,
    terminal,
  });

export const terminalOptions = () => invoke<TerminalOptions>("terminal_options");

export const getCurrentConfig = (agent: string) =>
  invoke<CurrentConfig>("get_current_config", { agent });

export const listProfiles = (agent: string) =>
  invoke<ProfileSummary[]>("list_profiles", { agent });

export const saveProfile = (
  agent: string,
  name: string,
  expectedRevision: string,
) => invoke<ProfileSummary>("save_profile", { agent, name, expectedRevision });

export const deleteProfile = (agent: string, name: string) =>
  invoke<void>("delete_profile", { agent, name });

export const updateConfigFile = (
  agent: string,
  key: string,
  content: string,
  expectedRevision: string,
) =>
  invoke<void>("update_config_file", { agent, key, content, expectedRevision });

export const getConfigWorkspace = (agent: string) =>
  invoke<ConfigWorkspace>("get_config_workspace", { agent });

export const validateConfigContent = (
  agent: string,
  key: string,
  content: string,
) =>
  invoke<ConfigValidation>("validate_config_content", { agent, key, content });

export const previewConfigChange = (
  agent: string,
  kind: ConfigChangeKind,
  target: string,
) =>
  invoke<ConfigChangePreview>("preview_config_change", { agent, kind, target });

export const applyConfigChange = (
  agent: string,
  preview: ConfigChangePreview,
) =>
  invoke<void>("apply_config_change", {
    agent,
    kind: preview.kind,
    target: preview.target,
    expectedCurrent: preview.currentRevision,
    expectedTarget: preview.targetRevision,
  });

export const setConfigGuard = (activity: ConfigActivity) =>
  invoke<void>("set_config_guard", {
    dirty: activity.dirty,
    busy: activity.busy,
  });
export const confirmConfigExit = () => invoke<void>("confirm_config_exit");
export const setDeleteGuard = (active: boolean) => invoke<void>("set_delete_guard", { active });
