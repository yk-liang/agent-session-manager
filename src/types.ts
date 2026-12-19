export type HostId = string | null;

export interface RemoteHostStatus {
  host: string;
  state: "idle" | "connecting" | "connected" | "waitingLogin" | "needsLogin" | "unreachable";
  phase?: "deploying";
  error?: string;
  reconnecting: boolean;
  connectionId?: number;
}

export interface AgentInfo {
  id: string;
  displayName: string;
  installed: boolean;
  supportsFork: boolean;
  supportsResume?: boolean;
  supportsArchive: boolean;
  supportsArchivedSessions: boolean;
  resumeEntrypoint?: string;
  dataDir: string | null;
  deletePolicy: "trash" | "permanent" | "readOnly";
  supportsEmptySessionCleanup?: boolean;
}

export interface SessionRef {
  /** 合并视图中指向另一物理来源，缺省沿用当前 Agent。 */
  sourceId?: string;
  sessionId: string;
  projectDir: string;
}

export interface CodexThread {
  source?: string;
  threadSource?: string;
  canResume: boolean;
  forkedFromId?: string;
  sideChat?: boolean;
  empty?: boolean;
}

export interface SessionFork {
  kind: "branch" | "sideChat" | "sideQuestion";
  parentId?: string;
}

export interface Subagent {
  id?: string;
  parentId?: string;
  parent?: SessionRef;
  orphan: boolean;
  projectOwner?: SessionRef & { cwd: string | null };
}

export interface SessionMeta extends SessionRef {
  cwd: string | null;
  title: string | null;
  model: string | null;
  version: string | null;
  client?: string | null;
  gitBranch: string | null;
  entrypoint: string | null;
  codex?: CodexThread;
  fork?: SessionFork;
  subagent?: Subagent;
  firstTs: string | null;
  lastTs: string | null;
  userCount: number;
  assistantCount: number;
  realUserCount: number;
  assistantTextCount: number;
  sizeBytes?: number;
  hasTranscript: boolean;
  archived?: boolean;
  /** 在 Agent 允许删除时进一步限制单条会话；缺省沿用 Agent 的策略。 */
  canDelete?: boolean;
  statsPending?: boolean;
  /** 仅前端：统计仍在后台计算，消息数沿用同一会话上次确认的值；未知统计不会带此标记。 */
  statsRetained?: boolean;
  /** 本次应用运行中实际打开正文失败的诊断；摘要刷新不能视为正文恢复。 */
  readError?: string;
}

export interface CatalogFilter {
  includeEmpty: boolean;
  includeArchived: boolean;
}

export interface SessionDeleteFailure {
  session: SessionMeta;
  error: string;
}

export interface EmptySessionTarget extends SessionRef {
  revision: string;
}

export interface EmptySessionPreviewTarget extends EmptySessionTarget {
  reason: string;
  modifiedAt: string | null;
}

export interface EmptySessionCandidate extends SessionMeta, EmptySessionPreviewTarget {
  displayProject: string;
}

export interface ConversationSearchHit extends SessionRef {
  eventIndex: number;
  eventId: string | null;
  role: "user" | "assistant" | "agent";
  snippet: string;
}

export interface ConversationSearchResult {
  hits: ConversationSearchHit[];
  skipped: number;
  cancelled: boolean;
}

export interface ConversationSearchTarget extends ConversationSearchHit {
  query: string;
}

export interface Project {
  sourceId?: string;
  dirName: string;
  displayPath: string;
  sessionCount: number;
  lastActivity: string | null;
}

export interface Catalog {
  revision?: number;
  /** 合并来源时用真实项目路径分组，避免某一版清空后切换选中的分组。 */
  groupByProjectPath?: boolean;
  projects: Project[];
  sessions: SessionMeta[];
  warnings: string[];
  projectlessSessionIds?: string[];
  sessionGroupHints?: SessionGroupHint[];
  missingProjectPaths?: string[];
}

export interface SessionGroupHint extends SessionRef {
  /** 展示项目根目录；null 表示独立自动工作区。源目录身份保持不变。 */
  root: string | null;
}

export interface SessionDetail {
  meta: SessionMeta;
  events: SessionEvent[];
  /** 开头这些事件是子会话分叉时继承自父会话的上下文。 */
  inherited: number;
  warnings?: string[];
}

export interface SessionEvent {
  type: "user" | "assistant" | "system" | "context" | "agent";
  /** 自动注入的运行上下文；保留原文，但不属于用户或助手对话。 */
  context?: { kind: string; label: string; summary?: string | null };
  /** 其他智能体发给本会话的消息；正文加密时内容为空。 */
  agent?: AgentEnvelope;
  uuid?: string;
  timestamp?: string;
  isMeta?: boolean;
  subtype?: string;
  content?: unknown;
  message?: {
    role?: string;
    model?: string;
    content: ContentBlock[] | string;
  };
}

export interface AgentEnvelope {
  kind: "task" | "message" | "result";
  /** 发送方与接收方在智能体树中的路径，例如 `/root` 与 `/root/review`。 */
  from: string;
  to: string;
  encrypted?: boolean;
}

export interface ContentBlock {
  /** 数据源保存的工具状态；有部分输出不代表已经完成。 */
  status?: "pending" | "running" | "completed" | "error" | "cancelled";
  /** 已确认日志行的引用；展开时向后端取正文。 */
  deferred?: string;
  type: string;
  text?: string;
  thinking?: string;
  name?: string;
  description?: string;
  source?: unknown;
  url?: string;
  image_url?: string;
  uri?: string;
  filename?: string;
  id?: string;
  input?: unknown;
  tool_use_id?: string;
  content?: unknown;
  is_error?: boolean;
  error_summary?: string;
  command_output_kind?: "empty" | "diff";
  /** 去掉工具回执、尾注和占位文字后的输出正文；原始结果仍在 `content`。 */
  output?: string;
  /** 工具把过长的输出另存到这个文件，结果里只有预览。 */
  output_file?: string;
  exit_code?: number;
  script_result?: ContentBlock;
  /** 脚本经会话函数转交的那次调用的 ID；两者各自保留，相邻时合成一张卡片。 */
  execution?: string;
  /** 后端给出的操作描述；延迟加载时只带标题所需字段，正文随原始数据一起读取。 */
  ops?: ToolOp[];
}

/** 行以空格、`-`、`+` 开头；起始行号未知时为空。 */
export interface DiffHunk {
  old_start: number | null;
  new_start: number | null;
  lines: string[];
}

/** 一个文件里的搜索命中；`context` 是 `-A`、`-B` 带出的上下文行。 */
export interface SearchHits {
  path: string;
  lines: { line?: number; text: string; context?: boolean }[];
}

export type BrowseOp =
  | { kind: "read"; path: string; start?: number; end?: number; total?: number; tail?: number }
  | { kind: "search"; pattern: string; paths?: string[]; in_file?: boolean; matches?: number; files?: number; hits?: SearchHits[]; truncated?: boolean }
  | { kind: "find"; pattern?: string; paths?: string[]; count?: number }
  | { kind: "list"; paths?: string[]; count?: number };

export type ChangeOp =
  | { kind: "edit"; path: string; added: number; removed: number; hunks?: DiffHunk[] }
  | { kind: "write"; path: string; lines: number; created?: boolean; content?: string }
  | { kind: "delete"; path: string };

export type ShellFilter =
  | { kind: "head" | "tail"; value: number }
  | { kind: "include" | "exclude"; value: string }
  | { kind: "count" };

export type ShellIntent =
  | "read" | "search" | "find" | "list" | "write" | "modify" | "script" | "run"
  | "diff" | "git_diff" | "git_log" | "git_commit" | "git_stage" | "git_push" | "git_change" | "git_read" | "git" | "github"
  | "test" | "build" | "install" | "remote" | "http" | "download" | "browser" | "database" | "agent" | "agent_manage"
  | "mkdir" | "remove" | "copy" | "move" | "link" | "sign" | "archive" | "permissions" | "process" | "kill" | "wait" | "open" | "count" | "inspect" | "transform" | "other";

type CommandOutcome = "no_match" | "differences";
type CommandExitOne = CommandOutcome | "silent_differences";

/** heredoc、`-c`/`-e` 参数或脚本工具的代码；`first` 是第一行有意义的代码。 */
interface ScriptInfo {
  lang?: string;
  title?: string;
  lines: number;
  first: string;
  body?: string;
}

export interface ShellOp {
  kind: "shell";
  command?: string;
  description?: string;
  exit_code?: number;
  outcome?: CommandOutcome;
  exit_one?: CommandExitOne;
  intent: ShellIntent;
  head?: string;
  more?: number;
  looped?: boolean;
  target?: string;
  append?: boolean;
  script?: ScriptInfo;
  steps?: (BrowseOp & { filters?: ShellFilter[] })[];
  actions?: { command: string; intent: ShellIntent; target?: string }[];
  related?: ShellIntent[];
  conditional?: boolean;
}

interface AskQuestion {
  question: string;
  header?: string;
  options: { label: string; description?: string }[];
  answer?: string;
}

/** exec 脚本里的一次工具调用；`ops` 与同名工具单独调用时的描述相同，求不出参数时为空。 */
export interface ExecCall {
  tool: string;
  ops?: ToolOp[];
  cwd?: string;
  target?: string;
  input?: unknown;
  expression?: string;
}

type ExecFeature = "parallel" | "loop" | "conditional" | "invalid";

/** exec 脚本访问的会话状态键；`calls` 是取出执行、但不能确认具体操作的函数，键名未知时为空串。 */
export interface ExecState {
  poll?: number;
  defines?: string[];
  calls?: string[];
  reads?: string[];
  writes?: string[];
}

export type ToolOp =
  | BrowseOp
  | ChangeOp
  | ShellOp
  | ({ kind: "script" } & ScriptInfo)
  | { kind: "exec"; calls: ExecCall[]; lines: number; lead?: [number, number]; features?: ExecFeature[]; state?: ExecState }
  | { kind: "skill"; name: string; args?: string; path?: string; body?: string }
  | { kind: "web_search"; queries: string[]; domain?: string; results?: number }
  | { kind: "web_fetch"; url: string; prompt?: string; find?: boolean }
  | { kind: "ask"; questions: AskQuestion[] }
  | { kind: "agent"; agent?: string; task: string; background?: boolean; encrypted?: boolean }
  | { kind: "message"; to: string; summary?: string; encrypted?: boolean }
  | { kind: "wait"; seconds?: number; target?: string }
  | { kind: "wake"; seconds: number; reason?: string }
  | { kind: "stop"; task: string; detail?: string }
  | { kind: "task_status"; task: string }
  | { kind: "terminal_input"; session: number; action: "poll" | "send" | "interrupt" }
  | { kind: "agent_list" }
  | { kind: "monitor"; description: string; minutes?: number }
  | { kind: "load_tools"; names: string[] }
  | { kind: "todo"; items: { text: string; status: string }[] }
  | { kind: "image"; path: string }
  | { kind: "generate_image"; path?: string }
  | { kind: "report"; title: string; summary?: string }
  | { kind: "mcp"; server: string; tool: string; title?: string };

export interface FilePresence {
  key: string;
  label: string;
  present: boolean;
}

export interface ProfileSummary {
  name: string;
  agent: string;
  createdAt: number;
  files: FilePresence[];
}

export interface CurrentFile {
  key: string;
  label: string;
  path: string;
  present: boolean;
  content: string | null;
}

export interface CurrentConfig {
  agent: string;
  files: CurrentFile[];
}

export interface ConfigValidation {
  valid: boolean;
  error: string | null;
}

export interface WorkspaceFile extends CurrentFile {
  revision: string;
  validation: ConfigValidation;
}

export interface ConfigBackup {
  id: string;
  createdAt: number;
  label: string;
  files: string[];
  legacy: boolean;
}

export interface ConfigWorkspace {
  agent: string;
  revision: string;
  files: WorkspaceFile[];
  profiles: ProfileSummary[];
  matchingProfiles: string[];
  overview: {
    model: string | null;
    provider: string | null;
    endpoint: string | null;
    mcpServers: string[];
  };
  backups: ConfigBackup[];
  warnings: string[];
}

export type ConfigChangeKind = "profile" | "backup";

export interface ConfigFileChange {
  key: string;
  label: string;
  path: string;
  action: "create" | "replace" | "remove" | "unchanged";
  before: string | null;
  after: string | null;
}

export interface ConfigChangePreview {
  kind: ConfigChangeKind;
  target: string;
  title: string;
  currentRevision: string;
  targetRevision: string;
  files: ConfigFileChange[];
}

export interface ConfigActivity {
  dirty: boolean;
  busy: boolean;
}

export type UpdateEligibilityReason =
  | "writable"
  | "needsElevation"
  | "readOnlyVolume"
  | "appTranslocated"
  | "notBundled"
  | "missingPubkey";

export interface UpdateEligibility {
  canInAppUpdate: boolean;
  reason: UpdateEligibilityReason;
  appPath: string | null;
  message: string | null;
}

export interface UpdateInfo {
  artifactId: string;
  currentVersion: string;
  version: string;
  pubDate: string | null;
  notes: string;
  releaseUrl: string;
}

export interface UpdateCandidate {
  info: UpdateInfo;
  eligibility: UpdateEligibility;
}

export type UpdateCheckSource = "auto" | "settings" | "menu";

export type UpdateCheckOutcome =
  | { kind: "idle" }
  | { kind: "upToDate" }
  | { kind: "available" }
  | { kind: "error"; message: string; releaseUrl: string };

export interface UpdateCheckState {
  id: number;
  inFlight: boolean;
  source: UpdateCheckSource | null;
  checkedAt: number | null;
  outcome: UpdateCheckOutcome;
}

export type UpdateInstallStage = "verifying" | "replacing" | "restarting";
export type UpdateTaskErrorStage = "download" | "verify" | "install";

export type UpdateTask =
  | { kind: "idle" }
  | { kind: "downloading"; taskId: number; info: UpdateInfo; downloadedBytes: number; totalBytes: number | null }
  | { kind: "ready"; info: UpdateInfo }
  | { kind: "installing"; info: UpdateInfo; stage: UpdateInstallStage }
  | { kind: "installedPendingRestart"; info: UpdateInfo; message: string }
  | { kind: "error"; stage: UpdateTaskErrorStage; info: UpdateInfo; message: string };

export interface UpdateState {
  seq: number;
  currentVersion: string;
  check: UpdateCheckState;
  candidate: UpdateCandidate | null;
  task: UpdateTask;
}
