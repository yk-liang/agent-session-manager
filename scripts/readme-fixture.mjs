// Synthetic sessions, usage and configuration for public screenshots.
export const screenshotTime = '2026-12-12T10:30:00-08:00';
const now = Date.parse(screenshotTime);
const names = {
  codex: 'Codex',
  claude: 'Claude Code',
  antigravity: 'Antigravity',
  qoder: 'Qoder',
  opencode: 'OpenCode',
  pi: 'Pi',
};
const projects = ['atlas-notes', 'design-system', 'weather-kit', 'docs-site'];
const models = {
  codex: 'gpt-5-codex',
  claude: 'claude-sonnet-4-5',
  antigravity: 'gemini-2.5-pro',
  opencode: 'qwen3-coder',
  qoder: 'qwen3-coder',
  pi: 'claude-sonnet-4-5',
};
const prices = {
  'gpt-5-codex': { source: 'models.dev', provider: 'openai', modelId: 'gpt-5-codex', currency: 'USD', rates: { input: 1.5, output: 10, cacheRead: 0.15 } },
  'claude-sonnet-4-5': { source: 'models.dev', provider: 'anthropic', modelId: 'claude-sonnet-4-5', currency: 'USD', rates: { input: 3, output: 15, cacheRead: 0.3, cacheWrite: 3.75 } },
  'gemini-2.5-pro': { source: 'models.dev', provider: 'google', modelId: 'gemini-2.5-pro', currency: 'USD', rates: { input: 1.25, output: 10, cacheRead: 0.125 } },
  'qwen3-coder': { source: 'custom', currency: 'CNY', originalRates: { input: 7, output: 28, cacheRead: 0.7 }, rates: { input: 1, output: 4, cacheRead: 0.1 } },
};
const sessionId = i => `47bdf210-0000-4000-8000-${String(i + 1).padStart(12, '0')}`;
const rootSearchId = sessionId(0);
const branchSearchId = sessionId(1);

const sessions = [
  {
    sessionId: rootSearchId, projectDir: 'atlas-notes',
    cwd: '/Users/demo/Projects/atlas-notes', title: '给笔记应用添加全文搜索', model: models.codex,
    version: null, gitBranch: 'feature/search', entrypoint: 'Codex Desktop',
    codex: { canResume: true },
    firstTs: new Date(now - 95 * 60_000).toISOString(),
    lastTs: new Date(now - 12 * 60_000).toISOString(),
    userCount: 4, assistantCount: 4, realUserCount: 4, assistantTextCount: 4,
    sizeBytes: 186_200, hasTranscript: true,
  },
  {
    sessionId: sessionId(101), projectDir: 'atlas-notes',
    cwd: '/Users/demo/Projects/atlas-notes', title: '检索现有索引结构与查询接口', model: models.codex,
    version: null, gitBranch: 'feature/search', entrypoint: 'Codex Desktop',
    codex: { canResume: false },
    subagent: { id: 'explorer', parentId: rootSearchId, parent: { sessionId: rootSearchId, projectDir: 'atlas-notes' }, orphan: false },
    firstTs: new Date(now - 82 * 60_000).toISOString(),
    lastTs: new Date(now - 18 * 60_000).toISOString(),
    userCount: 1, assistantCount: 2, realUserCount: 1, assistantTextCount: 2,
    sizeBytes: 54_800, hasTranscript: true,
  },
  {
    sessionId: sessionId(102), projectDir: 'atlas-notes',
    cwd: '/Users/demo/Projects/atlas-notes', title: '补充键盘导航与关键词高亮测试', model: models.codex,
    version: null, gitBranch: 'feature/search', entrypoint: 'Codex Desktop',
    codex: { canResume: false },
    subagent: { id: 'worker', parentId: rootSearchId, parent: { sessionId: rootSearchId, projectDir: 'atlas-notes' }, orphan: false },
    firstTs: new Date(now - 64 * 60_000).toISOString(),
    lastTs: new Date(now - 15 * 60_000).toISOString(),
    userCount: 1, assistantCount: 2, realUserCount: 1, assistantTextCount: 2,
    sizeBytes: 68_400, hasTranscript: true,
  },
  {
    sessionId: branchSearchId, projectDir: 'atlas-notes',
    cwd: '/Users/demo/Projects/atlas-notes', title: '支持拼音首字母与模糊匹配', model: models.codex,
    version: null, gitBranch: 'feature/search-fuzzy', entrypoint: 'Codex Desktop',
    codex: { canResume: true, forkedFromId: rootSearchId },
    fork: { kind: 'branch', parentId: rootSearchId },
    firstTs: new Date(now - 95 * 60_000).toISOString(),
    lastTs: new Date(now - 24 * 60_000).toISOString(),
    userCount: 2, assistantCount: 2, realUserCount: 2, assistantTextCount: 2,
    sizeBytes: 214_600, hasTranscript: true,
  },
  {
    sessionId: sessionId(2), projectDir: 'atlas-notes',
    cwd: '/Users/demo/Projects/atlas-notes', title: '评估中文分词包体积与冷启动开销', model: models.codex,
    version: null, gitBranch: 'feature/search', entrypoint: 'Codex Desktop',
    codex: { canResume: false, forkedFromId: rootSearchId, sideChat: true },
    fork: { kind: 'sideChat', parentId: rootSearchId },
    firstTs: new Date(now - 95 * 60_000).toISOString(),
    lastTs: new Date(now - 52 * 60_000).toISOString(),
    userCount: 1, assistantCount: 1, realUserCount: 1, assistantTextCount: 1,
    sizeBytes: 92_300, hasTranscript: true,
  },
  {
    sessionId: sessionId(3), projectDir: 'design-system',
    cwd: '/Users/demo/Projects/design-system', title: '批量校验深色主题令牌对比度', model: models.codex,
    version: null, gitBranch: 'main', entrypoint: 'Codex CLI',
    codex: { source: 'exec', canResume: true },
    firstTs: new Date(now - 190 * 60_000).toISOString(),
    lastTs: new Date(now - 135 * 60_000).toISOString(),
    userCount: 1, assistantCount: 2, realUserCount: 1, assistantTextCount: 2,
    sizeBytes: 128_500, hasTranscript: true,
  },
  {
    sessionId: sessionId(4), projectDir: 'design-system',
    cwd: '/Users/demo/Projects/design-system', title: '优化长列表的滚动性能', model: models.codex,
    version: null, gitBranch: 'main', entrypoint: 'Codex Desktop',
    codex: { canResume: true },
    firstTs: new Date(now - 260 * 60_000).toISOString(),
    lastTs: new Date(now - 210 * 60_000).toISOString(),
    userCount: 2, assistantCount: 2, realUserCount: 2, assistantTextCount: 2,
    sizeBytes: 245_100, hasTranscript: true,
  },
  {
    sessionId: sessionId(5), projectDir: 'weather-kit',
    cwd: '/Users/demo/Projects/weather-kit', title: '为天气卡片添加加载状态', model: models.codex,
    version: null, gitBranch: 'main', entrypoint: 'Codex Desktop',
    codex: { canResume: true },
    firstTs: new Date(now - 420 * 60_000).toISOString(),
    lastTs: new Date(now - 360 * 60_000).toISOString(),
    userCount: 2, assistantCount: 2, realUserCount: 2, assistantTextCount: 2,
    sizeBytes: 312_400, hasTranscript: true,
  },
  {
    sessionId: sessionId(6), projectDir: 'docs-site',
    cwd: '/Users/demo/Projects/docs-site', title: '整理项目的快速开始文档', model: models.codex,
    version: null, gitBranch: 'main', entrypoint: 'Codex Desktop',
    codex: { canResume: true },
    firstTs: new Date(now - 540 * 60_000).toISOString(),
    lastTs: new Date(now - 490 * 60_000).toISOString(),
    userCount: 2, assistantCount: 2, realUserCount: 2, assistantTextCount: 2,
    sizeBytes: 289_600, hasTranscript: true,
  },
];

const branchConversation = [
  { type: 'context', context: { kind: 'environment', label: '项目上下文' }, message: { content: 'Synthetic project context for the public screenshots.' } },
  { type: 'user', message: { content: '为 Atlas Notes 增加全文搜索。支持关键词高亮、键盘导航，保留现有的深色界面。' } },
  { type: 'assistant', message: { content: '已完成基础全文搜索、关键词高亮与 **⌘ K** 快捷键支持。' } },
  { type: 'user', message: { content: '在这个搜索实现的基础上增加拼音首字母与模糊匹配，并补充单元测试。' } },
  {
    type: 'assistant',
    message: {
      content: [
        {
          type: 'tool_use',
          id: 'demo-tool-edit',
          name: 'apply_patch',
          status: 'completed',
          ops: [
            { kind: 'edit', path: '/Users/demo/Projects/atlas-notes/src/search/matcher.ts', added: 28, removed: 4 },
          ],
        },
        {
          type: 'tool_result',
          tool_use_id: 'demo-tool-edit',
          status: 'completed',
          output: 'Updated 2 files.',
        },
        {
          type: 'tool_use',
          id: 'demo-tool-test',
          name: 'exec_command',
          status: 'completed',
          ops: [{ kind: 'shell', head: 'npm test -- search', command: 'npm test -- search', intent: 'test', exit_code: 0 }],
        },
        {
          type: 'tool_result',
          tool_use_id: 'demo-tool-test',
          status: 'completed',
          exit_code: 0,
          output: '12 passed (0 failed)',
        },
        {
          type: 'text',
          text: '## 已支持拼音与模糊匹配\n\n查询匹配器现已同时支持**精确子串、拼音首字母与轻量模糊容错**，并按命中相关度排序。\n\n| 匹配模式 | 示例输入 | 排序权重 |\n| --- | --- | --- |\n| 标题精确命中 | `全文搜索` | 最高 |\n| 拼音首字母 | `qwss` | 高 |\n| 轻量模糊容错 | `搜素` | 标准 |\n\n检索面板复用现有深色主题令牌，键盘 `↑` `↓` 与 `⌘ K` 交互保持一致。',
        },
      ],
    },
  },
  { type: 'user', message: { content: '再补几组中英文混合、大小写和空结果的边界回归用例。' } },
  {
    type: 'assistant',
    message: {
      content: '已补充 3 组边界回归并全部通过：\n\n- [x] 中文与拼音首字母混合检索\n- [x] 英文大小写不敏感匹配与片段高亮\n- [x] 空结果保留输入词并提示尝试其他关键词',
    },
  },
].map((event, i) => ({ ...event, uuid: `demo-branch-msg-${i}`, timestamp: new Date(now - (28 - i * 2) * 60_000).toISOString() }));

// Summary cards, chart buckets and model totals are derived from these same requests.
const dailyCounts = [
  24, 38, 32, 41, 29, 14, 11,
  35, 44, 39, 46, 33, 18, 12,
  28, 36, 48, 31, 40, 16, 15,
  34, 42, 37, 45, 29, 19, 13,
  31, 26,
];
const requestDays = dailyCounts.flatMap((count, day) => Array.from({ length: count }, (_, slot) => ({ day, slot })));
const agentCycle = [
  'codex', 'codex', 'claude', 'codex', 'antigravity',
  'claude', 'codex', 'qoder', 'antigravity', 'codex',
  'claude', 'opencode', 'codex', 'pi', 'antigravity',
];
const events = requestDays.map(({ day, slot }, i) => {
  const agent = agentCycle[i % agentCycle.length];
  const time = now - day * 86_400_000 - (slot * 6 + 5) * 60_000;
  const inputTokens = 24_000 + ((i * 7919) % 72_000);
  const outputTokens = 450 + ((i * 137) % 2800);
  const cacheReadTokens = Math.floor(inputTokens * (0.78 + (i % 16) / 100));
  const latencyMs = 13_000 + (i % 12) * 1900;
  const price = prices[models[agent]];
  const { input: inputRate, output: outputRate, cacheRead: cacheReadRate, cacheWrite: cacheWriteRate = inputRate } = price.rates;
  const inputUsd = (inputTokens - cacheReadTokens) * inputRate / 1e6;
  const cacheReadUsd = cacheReadTokens * cacheReadRate / 1e6;
  const outputUsd = outputTokens * outputRate / 1e6;
  const provider = agent === 'codex'
    ? 'openai'
    : agent === 'claude' || agent === 'pi'
      ? 'anthropic'
      : agent === 'antigravity'
        ? 'google'
        : 'qwen';
  return {
    id: `demo-request-${String(i).padStart(4, '0')}`, agent, time,
    session: sessions[i % sessions.length].sessionId, model: models[agent],
    status: 'success', partial: false, inputTokens, outputTokens, cacheReadTokens,
    cacheWriteTokens: 0, reasoningTokens: agent === 'codex' || agent === 'antigravity' ? Math.floor(outputTokens * 0.35) : 0,
    unclassifiedTokens: 0, inputRecorded: true, outputRecorded: true,
    cacheReadRecorded: true, cacheWriteRecorded: false, reasoningRecorded: agent === 'codex' || agent === 'antigravity',
    outputTps: outputTokens / (latencyMs / 1000),
    cost: {
      source: price.source, currency: price.currency, totalUsd: inputUsd + cacheReadUsd + outputUsd,
      inputRate, outputRate, cacheReadRate, cacheWriteRate, inputUsd, cacheReadUsd, outputUsd, cacheWriteUsd: 0, longContext: false,
    },
    request: {
      requestId: `demo-response-${i}`, provider,
      project: `/Users/demo/Projects/${projects[i % projects.length]}`,
      client: agent === 'codex' ? 'Codex Desktop' : names[agent], kind: null,
      effort: agent === 'codex' ? 'high' : null, tier: null, version: null, source: agent === 'codex' ? 'appServer' : 'cli',
      stop: 'end_turn', httpStatus: null, startedAt: time - latencyMs, finishedAt: time,
      timing: agent === 'codex' ? 'codex_boundary' : 'recorded', latencyMs, ttftMs: null, ttftScope: null,
      scope: 'request',
    },
  };
});

const configContent = 'model = "gpt-5-codex"\nmodel_reasoning_effort = "high"\n\n[projects."/Users/demo/Projects/atlas-notes"]\ntrust_level = "trusted"\n';
const configFile = {
  key: 'config.toml', label: 'config.toml', path: '/Users/demo/.codex/config.toml',
  present: true, content: configContent, revision: 'demo-config-1', validation: { valid: true, error: null },
};

export const screenshotFixture = {
  agents: Object.entries(names).map(([id, displayName]) => ({
    id,
    displayName,
    installed: true,
    supportsFork: id === 'codex' || id === 'claude' || id === 'qoder',
    supportsArchive: id === 'codex',
    supportsArchivedSessions: id === 'codex' || id === 'opencode' || id === 'antigravity',
    supportsEmptySessionCleanup: id === 'codex' || id === 'qoder',
    dataDir: `/Users/demo/.${id}`,
    deletePolicy: id === 'opencode' || id === 'codex' ? 'permanent' : 'trash',
  })),
  catalog: {
    sessions, warnings: [],
    projects: projects.map(dirName => {
      const scoped = sessions.filter(s => s.projectDir === dirName && !s.subagent);
      return {
        dirName, displayPath: `/Users/demo/Projects/${dirName}`,
        sessionCount: scoped.length,
        lastActivity: scoped[0]?.lastTs ?? null,
      };
    }),
  },
  branchConversation,
  branchInherited: 3,
  events,
  prices,
  workspace: {
    agent: 'codex', revision: 'demo-workspace-1', files: [configFile],
    profiles: ['日常开发', '深入推理', '快速原型'].map((name, i) => ({
      name, agent: 'codex', createdAt: now - (i + 1) * 86_400_000,
      files: [{ key: configFile.key, label: configFile.label, present: true }],
    })),
    matchingProfiles: ['日常开发'],
    overview: { model: 'gpt-5-codex', provider: 'openai', endpoint: null, mcpServers: [] },
    backups: [
      { id: 'demo-backup-1', createdAt: now - 3_600_000, label: '应用配置「日常开发」', files: ['config.toml'], legacy: false },
      { id: 'demo-backup-2', createdAt: now - 86_400_000, label: '编辑 config.toml', files: ['config.toml'], legacy: false },
    ],
    warnings: [],
  },
};

// Runs in the browser via addInitScript.
export function installScreenshotFixture(fixture) {
  localStorage.setItem('agent-session-manager.ui-preferences.v1', JSON.stringify({
    host: null,
    enabledRemoteHosts: ['dev-linux'],
    agents: { local: 'codex', usage: 'all' },
    sessionList: { includeEmpty: false, includeArchived: false },
    conversation: { tool: true, thinking: true, context: false, markdown: true },
    panelWidths: { sidebar: 224, sessions: 336 },
    sidebarCollapsed: false,
    updates: { autoCheck: false, skippedVersion: null },
  }));
  window.__SCREENSHOT_CALLS__ = [];
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  window.__TAURI_INTERNALS__ = { transformCallback: callback => callback, invoke: async (command, args = {}) => {
    window.__SCREENSHOT_CALLS__.push(command);
    switch (command) {
      case 'list_agents': return fixture.agents;
      case 'count_sessions': return fixture.catalog.sessions.filter(s => !s.subagent).length;
      case 'catalog': return fixture.catalog;
      case 'read_session': {
        const meta = fixture.catalog.sessions.find(s => s.sessionId === args.sessionId) ?? fixture.catalog.sessions[0];
        return {
          meta,
          events: fixture.branchConversation,
          inherited: meta.fork ? fixture.branchInherited : 0,
        };
      }
      case 'get_config_workspace': return fixture.workspace;
      case 'remote_host_statuses': return [{ host: 'dev-linux', state: 'connected', reconnecting: false, connectionId: 1 }];
      case 'list_ssh_hosts': return ['dev-linux', 'gpu-box'];
      case 'get_update_state': return { seq: 1, currentVersion: '0.1.42', phase: 'idle' };
      case 'check_for_update': return { seq: 2, currentVersion: '0.1.42', phase: 'idle' };
      case 'usage_sync_status': return { sequence: 1, revision: 1, updatedAt: Date.now(), syncing: [], progress: null,
        recollecting: [], failedAgents: [], unavailable: false };
      case 'read_usage_summary': {
        const { from, to, bounds } = args.query;
        const rows = fixture.events.filter(e => (from == null || e.time >= from) && (to == null || e.time < to)).map(e => ({
          ...e, date: new Date(e.time).toISOString().slice(0, 10),
          bucketStart: bounds.find((start, i) => e.time >= start && e.time < bounds[i + 1]) ?? null,
          totalTokens: e.inputTokens + e.outputTokens, recordCount: 1, requestCount: 1, requestCountIncomplete: false,
          successCount: Number(e.status === 'success'), failedCount: Number(e.status === 'failed'),
          costUsd: e.cost.totalUsd, costIncomplete: false,
          [e.cost.source === 'custom' ? 'customCostUsd' : 'referenceCostUsd']: e.cost.totalUsd,
          cacheReadIncomplete: false,
          cacheInputTokens: e.inputTokens,
          cacheInputReadTokens: e.cacheReadTokens,
          cacheInputWriteTokens: e.cacheWriteTokens,
          cacheExcludedCount: 0,
        }));
        return {
          revision: 'demo-1', syncedAgents: fixture.agents.map(a => a.id), rows,
          projects: rows.map(row => ({ ...row, key: row.request.project ?? '' })),
          providers: rows.map(row => ({ ...row, key: row.request.provider ?? '' })),
        };
      }
      case 'read_request_events': {
        const q = args.query;
        const scoped = fixture.events.filter(e => (!q.agent || q.agent === e.agent) && (q.from == null || e.time >= q.from) && (q.to == null || e.time < q.to));
        const match = (event, facet) =>
          (facet === 'models' || q.model == null || event.model === q.model) &&
          (facet === 'projects' || q.project == null || (event.request.project ?? '') === q.project) &&
          (facet === 'results' || q.status == null || event.status === q.status);
        const filtered = scoped.filter(event => match(event));
        const filters = q.includeFilters ? Object.fromEntries(Object.entries({
          models: event => event.model,
          projects: event => event.request.project ?? '',
          results: event => event.status,
        }).map(([facet, key]) => {
          const counts = {};
          for (const event of scoped.filter(event => match(event, facet))) {
            const id = key(event);
            counts[id] = (counts[id] ?? 0) + 1;
          }
          return [facet, counts];
        })) : undefined;
        const pageSize = q.limit ?? 50, page = q.page ?? 1;
        return { events: filtered.slice((page - 1) * pageSize, page * pageSize), total: filtered.length,
          hasCacheWrites: filtered.some(event => event.cacheWriteTokens > 0),
          hasServiceTiers: filtered.some(event => event.request.tier?.trim()), page, pageSize, revision: 'demo-1', filters };
      }
      case 'get_model_prices': return {
        models: [
          { model: 'gpt-5-codex', price: fixture.prices['gpt-5-codex'] },
          { model: 'claude-sonnet-4-5', price: fixture.prices['claude-sonnet-4-5'] },
          { model: 'gemini-2.5-pro', price: fixture.prices['gemini-2.5-pro'] },
          { model: 'qwen3-coder', price: fixture.prices['qwen3-coder'] },
        ],
        catalog: {
          revision: 1,
          sources: [
            { id: 'models.dev', name: 'Models.dev', url: 'https://models.dev/api.json', fetchedAt: Date.now(), modelCount: 120, pricedCount: 100, stale: false, error: null },
            { id: 'litellm', name: 'LiteLLM', url: 'https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json', fetchedAt: Date.now(), modelCount: 200, pricedCount: 160, stale: false, error: null },
          ],
          customCount: 1,
          exchangeRateCnyPerUsd: 7,
        },
      };
      case 'search_reference_prices': return [];
      case 'refresh_reference_prices':
      case 'set_custom_price':
      case 'delete_custom_price': return { revision: 2, sources: [], customCount: 1, exchangeRateCnyPerUsd: 7 };
      case 'plugin:event|listen': return 1;
      case 'plugin:event|unlisten':
      case 'watch_sessions':
      case 'check_usage_now':
      case 'cancel_usage_summary':
      case 'cancel_request_events':
      case 'cancel_catalog':
      case 'cancel_conversation_search':
      case 'set_config_guard': return null;
      default: throw Error(`Unexpected screenshot command: ${command}`);
    }
  } };
}
