import { Channel, invoke } from "@tauri-apps/api/core";
import { mergeSourceCatalogs, sessionsBySource, sourceRef, sourceSession, type SourceCatalogs } from "./sessionSources";
import { catalogGroups } from "./sessionGroups";
import { sessionKey } from "./utils";
import type { TerminalApp, TerminalOptions, TerminalPreference } from "./terminal";
import type {
  AgentInfo,
  Catalog,
  CatalogFilter,
  CurrentConfig,
  HostId,
  ProfileSummary,
  RemoteHostStatus,
  SessionDetail,
  ConfigWorkspace,
  ConfigValidation,
  ConfigChangeKind,
  ConfigChangePreview,
  ConfigActivity,
  ConversationSearchHit,
  ConversationSearchResult,
  EmptySessionCandidate,
  EmptySessionPreviewTarget,
  EmptySessionTarget,
  SessionMeta,
  SessionRef,
  UpdateStatus,
  UsageIntegration,
} from "./types";

const hostArg = (host: HostId): { host?: string } => (host === null ? {} : { host });

export const listSshHosts = () => invoke<string[]>("list_ssh_hosts");
export const disconnectRemoteHost = (host: string) =>
  invoke<void>("disconnect_remote_host", { host });
export const remoteHostStatuses = () => invoke<RemoteHostStatus[]>("remote_host_statuses");
export const connectRemoteHost = (host: string) =>
  invoke<void>("connect_remote_host", { host });
export const loginRemoteHost = (host: string, terminal: TerminalPreference = "auto") =>
  invoke<TerminalApp>("login_remote_host", { host, terminal });
export const cancelRemoteLogin = (host: string) =>
  invoke<void>("cancel_remote_login", { host });

export const listAgents = (host: HostId = null) => invoke<AgentInfo[]>("list_agents", hostArg(host));
export const countSessions = (agent: string, filter: CatalogFilter, host: HostId = null) =>
  invoke<number | null>("count_sessions", { agent, ...filter, groupEditions: agent === "qoder", ...hostArg(host) });
export const openDataDir = (agent: string) => invoke<void>("open_data_dir", { agent });

export const usageSyncStatus = (host: HostId = null) =>
  invoke<import("./usage/types").UsageSyncState>("usage_sync_status", hostArg(host));
export const checkUsageNow = (host: HostId = null) => invoke<void>("check_usage_now", hostArg(host));
export const recollectUsage = (agent: string, host: HostId = null) =>
  invoke<import("./usage/types").UsageSyncState>("recollect_usage", { agent, ...hostArg(host) });
export const listUsageIntegrations = () => invoke<UsageIntegration[]>("list_usage_integrations");
export const setUsageIntegration = (agent: string, enabled: boolean) =>
  invoke<UsageIntegration>("set_usage_integration", { agent, enabled });
let summaryGeneration = Date.now();
export const nextSummaryGeneration = () => ++summaryGeneration;
export const readUsageSummary = (
  query: import("./usage/types").UsageSummaryQuery,
  generation: number,
  host: HostId = null,
) => invoke<import("./usage/types").UsageSummary>("read_usage_summary", { query, generation, ...hostArg(host) });
export const cancelUsageSummary = (host: HostId = null) =>
  invoke<void>("cancel_usage_summary", { generation: nextSummaryGeneration(), ...hostArg(host) });
let eventGeneration = Date.now();
export const nextEventGeneration = () => ++eventGeneration;
export const readRequestEvents = (
  query: import("./usage/types").EventQuery,
  generation: number,
  host: HostId = null,
) => invoke<import("./usage/types").EventPage>("read_request_events", { query, generation, ...hostArg(host) });
export const cancelRequestEvents = (host: HostId = null) =>
  invoke<void>("cancel_request_events", { generation: nextEventGeneration(), ...hostArg(host) });
export const clearOrphanRequests = (agents: string[], olderThanDays: number | null, host: HostId = null) =>
  invoke<number>("clear_orphan_requests", { query: { agents, olderThanDays }, ...hostArg(host) });
export const getModelPrices = (agent?: string, host: HostId = null) =>
  invoke<import("./usage/types").ModelPricesResponse>("get_model_prices", {
    agent: agent && agent !== "all" ? agent : null,
    ...hostArg(host),
  });
export const setCustomPrice = (input: import("./usage/types").CustomPriceInput) =>
  invoke<import("./usage/types").PricingCatalogStatus>("set_custom_price", { input });
export const deleteCustomPrice = (model: string) =>
  invoke<import("./usage/types").PricingCatalogStatus>("delete_custom_price", { model });
export const refreshReferencePrices = () =>
  invoke<import("./usage/types").PricingCatalogStatus>("refresh_reference_prices");
export const searchReferencePrices = (query: string, limit = 30) =>
  invoke<import("./usage/types").ReferenceSearchItem[]>("search_reference_prices", { query, limit });

/** 目录始终包含空会话，是否显示由前端决定，切换时无需重新扫描。 */
export async function catalog(
  agent: string,
  includeArchived: boolean,
  generation: number,
  revision?: number,
  host: HostId = null,
) {
  const view = await invoke<Catalog | SourceCatalogs | null>("catalog", {
    agent,
    includeEmpty: true,
    includeArchived,
    generation,
    revision,
    groupEditions: agent === "qoder",
    ...hostArg(host),
  });
  return view && "sources" in view ? mergeSourceCatalogs(view) : view;
}

let catalogGeneration = Date.now();
export const nextCatalogGeneration = () => ++catalogGeneration;
export const refineCatalog = (
  agent: string,
  includeArchived: boolean,
  generation: number,
  revision?: number,
  host: HostId = null,
) => invoke<Catalog | null>("refine_catalog", { agent, includeEmpty: true, includeArchived, generation, revision, ...hostArg(host) });
export const cancelCatalog = (host: HostId = null) =>
  invoke<void>("cancel_catalog", { generation: nextCatalogGeneration(), ...hostArg(host) });
export const readToolPayload = (token: string, host: HostId = null) =>
  invoke<import("./types").ContentBlock>("read_tool_payload", { token, ...hostArg(host) });

export const watchSessions = (agent: string | null, generation: number, host: HostId = null) =>
  invoke<void>("watch_sessions", { agent, generation, ...hostArg(host) });

export async function readSession(
  agent: string,
  projectDir: string,
  sessionId: string,
  host: HostId = null,
) {
  const detail = await invoke<SessionDetail>("read_session", {
    agent,
    projectDir,
    sessionId,
    view: true,
    ...hostArg(host),
  });
  return { ...detail, meta: sourceSession(agent, detail.meta) };
}

const rawRefs = (sessions: SessionRef[]) => sessions.map(({ projectDir, sessionId }) => ({ projectDir, sessionId }));

let searchGeneration = Date.now();
const nextSearchGeneration = () => ++searchGeneration;

/** 各来源依次搜索，`onPreview` 在完成前收到截至当时的全部命中。 */
export async function searchConversations(
  view: string,
  query: string,
  sessions: SessionMeta[],
  onPreview: (hits: ConversationSearchHit[]) => void,
  signal: AbortSignal,
  host: HostId = null,
) {
  const generation = nextSearchGeneration();
  const results: ConversationSearchResult = { hits: [], skipped: 0, cancelled: false };
  for (const [agent, targets] of sessionsBySource(view, sessions)) {
    if (signal.aborted) { results.cancelled = true; break; }
    // 预览经通道推送，可能晚于该来源的最终结果到达。
    let settled = false;
    const progress = new Channel<ConversationSearchHit[]>(hits => {
      if (!settled && !signal.aborted) onPreview([...results.hits, ...hits.map(hit => sourceRef(agent, hit))]);
    });
    const result = await invoke<ConversationSearchResult>("search_conversations", {
      agent,
      query,
      targets: rawRefs(targets),
      generation,
      progress,
      ...hostArg(host),
    }).finally(() => { settled = true; });
    if (result.cancelled) { results.cancelled = true; break; }
    results.skipped += result.skipped;
    for (const hit of result.hits) results.hits.push(sourceRef(agent, hit));
  }
  return results;
}

export const cancelConversationSearch = (host: HostId = null) =>
  invoke<void>("cancel_conversation_search", { generation: nextSearchGeneration(), ...hostArg(host) });

type DeleteResult = { removed: SessionRef[]; failures: { session: SessionRef; error: string }[] };

interface EmptySessionPreviews {
  grouped: boolean;
  sources: Record<string, { catalog: Catalog; targets: EmptySessionPreviewTarget[] }>;
  warnings: string[];
}

export async function previewEmptySessions(view: string, project: string | null, host: HostId = null) {
  const preview = await invoke<EmptySessionPreviews>("preview_empty_sessions", {
    agent: view,
    ...hostArg(host),
  });
  const sources = Object.entries(preview.sources);
  const catalog = preview.grouped ? mergeSourceCatalogs({ sources: Object.fromEntries(sources.map(([id, result]) => [id, result.catalog])) })
    : sources[0]?.[1].catalog;
  if (!catalog) return { sessions: [], kept: 0, warnings: preview.warnings };

  const verified = new Map(sources.flatMap(([id, result]) => result.targets.map(target => [sessionKey(sourceRef(id, target)), target] as const)));
  const { groups, byGroup } = catalogGroups(catalog);
  const sessions: EmptySessionCandidate[] = [];
  let kept = 0;
  for (const group of groups) {
    if (project !== null && group.dirName !== project) continue;
    for (const session of byGroup.get(group.dirName) ?? []) {
      const target = verified.get(sessionKey(session));
      if (target?.revision) {
        const { revision, reason, modifiedAt } = target;
        sessions.push({ ...session, revision, reason, modifiedAt, displayProject: group.displayPath });
      } else {
        kept++;
      }
    }
  }
  return { sessions, kept, warnings: [...preview.warnings, ...catalog.warnings] };
}

export const deleteSessions = (
  view: string,
  sessions: SessionRef[],
  onProgress: (settled: number) => void,
  host: HostId = null,
) =>
  deleteBySource(view, sessions, onProgress, (agent, targets, progress) =>
    invoke<DeleteResult>("delete_sessions", { agent, sessions: rawRefs(targets), progress, ...hostArg(host) }));

export const deleteEmptySessions = (
  view: string,
  sessions: EmptySessionTarget[],
  onProgress: (settled: number) => void,
  host: HostId = null,
) =>
  deleteBySource(view, sessions, onProgress, (agent, targets, progress) =>
    invoke<DeleteResult>("delete_empty_sessions", {
      agent,
      targets: targets.map(({ sessionId, projectDir, revision }) => ({ sessionId, projectDir, revision })),
      progress,
      ...hostArg(host),
    }));

/** 各来源分批持有用量账本写锁；即使下一批失败，也保留已完成来源的结果。 */
async function deleteBySource<T extends SessionRef>(view: string, sessions: T[], onProgress: (settled: number) => void,
  run: (agent: string, targets: T[], progress: Channel<number>) => Promise<DeleteResult>) {
  const result: DeleteResult = { removed: [], failures: [] };
  let completed = 0;
  for (const [agent, targets] of sessionsBySource(view, sessions)) {
    const offset = completed;
    let settled = false;
    try {
      const batch = await run(agent, targets, new Channel<number>(count => { if (!settled) onProgress(offset + count); }));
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

export const setSessionArchived = (
  agent: string,
  session: SessionMeta,
  archived: boolean,
  host: HostId = null,
) =>
  invoke<{ changed: { session: SessionRef; archived: boolean }[]; error: string | null } | null>(
    "set_session_archived",
    { agent, projectDir: session.projectDir, sessionId: session.sessionId, archived, ...hostArg(host) },
  );

export const resumeCommand = (agent: string, sessionId: string, fork = false, host: HostId = null) =>
  invoke<string | null>("resume_command", { agent, sessionId, fork, ...hostArg(host) });

export const resumeInTerminal = (
  agent: string,
  sessionId: string,
  cwd?: string,
  fork = false,
  terminal: TerminalPreference = "auto",
  host: HostId = null,
) =>
  invoke<TerminalApp>("resume_in_terminal", {
    agent,
    sessionId,
    cwd: cwd ?? null,
    fork,
    terminal,
    ...hostArg(host),
  });

export const terminalOptions = () => invoke<TerminalOptions>("terminal_options");

export const getCurrentConfig = (agent: string, host: HostId = null) =>
  invoke<CurrentConfig>("get_current_config", { agent, ...hostArg(host) });

export const listProfiles = (agent: string, host: HostId = null) =>
  invoke<ProfileSummary[]>("list_profiles", { agent, ...hostArg(host) });

export const saveProfile = (
  agent: string,
  name: string,
  expectedRevision: string,
  host: HostId = null,
) => invoke<ProfileSummary>("save_profile", { agent, name, expectedRevision, ...hostArg(host) });

export const deleteProfile = (agent: string, name: string, host: HostId = null) =>
  invoke<void>("delete_profile", { agent, name, ...hostArg(host) });

export const updateConfigFile = (
  agent: string,
  key: string,
  content: string,
  expectedRevision: string,
  host: HostId = null,
) =>
  invoke<void>("update_config_file", { agent, key, content, expectedRevision, ...hostArg(host) });

export const getConfigWorkspace = (agent: string, host: HostId = null) =>
  invoke<ConfigWorkspace>("get_config_workspace", { agent, ...hostArg(host) });

export const validateConfigContent = (
  agent: string,
  key: string,
  content: string,
  host: HostId = null,
) =>
  invoke<ConfigValidation>("validate_config_content", { agent, key, content, ...hostArg(host) });

export const previewConfigChange = (
  agent: string,
  kind: ConfigChangeKind,
  target: string,
  host: HostId = null,
) =>
  invoke<ConfigChangePreview>("preview_config_change", { agent, kind, target, ...hostArg(host) });

export const applyConfigChange = (
  agent: string,
  preview: ConfigChangePreview,
  host: HostId = null,
) =>
  invoke<void>("apply_config_change", {
    agent,
    kind: preview.kind,
    target: preview.target,
    expectedCurrent: preview.currentRevision,
    expectedTarget: preview.targetRevision,
    ...hostArg(host),
  });

export const setConfigGuard = (activity: ConfigActivity) =>
  invoke<void>("set_config_guard", {
    dirty: activity.dirty,
    busy: activity.busy,
  });
export const confirmConfigExit = () => invoke<void>("confirm_config_exit");
export const setDeleteGuard = (active: boolean) => invoke<void>("set_delete_guard", { active });

export const getUpdateState = () => invoke<UpdateStatus>("get_update_state");
export const checkForUpdate = (manual: boolean) => invoke<UpdateStatus>("check_for_update", { manual });
export const downloadUpdate = () => invoke<UpdateStatus>("download_update");
export const cancelUpdateDownload = () => invoke<UpdateStatus>("cancel_update_download");
export const installAndRestartUpdate = (discardConfigDraft = false) =>
  invoke<void>("install_and_restart_update", { discardConfigDraft });
export const relaunchInstalledUpdate = (quitOnly = false, discardConfigDraft = false) =>
  invoke<void>("relaunch_installed_update", { quitOnly, discardConfigDraft });
