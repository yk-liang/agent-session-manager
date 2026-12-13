import assert from 'node:assert/strict';
import path from 'node:path';
import { chromium, webkit } from 'playwright';
import { artifactDir, baseURL, engine } from '../helpers/browser.mjs';

const browser = engine === 'webkit'
  ? await webkit.launch({ headless: true })
  : await chromium.launch({ channel: 'chrome', headless: true });

try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2 });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));

  await page.addInitScript(() => {
    const LONG_HOST = 'prod-gpu-cluster-east-01-very-long-hostname';
    const LOGIN_HOST = 'staging-arm';
    const DOWN_HOST = 'lab-unreachable';

    const params = new URLSearchParams(location.search);
    const mode = params.get('mode') ?? 'default';

    const localSession = {
      sessionId: 'local-1',
      projectDir: 'local-proj',
      cwd: '/Users/demo/local-app',
      title: '本机调试会话',
      model: 'claude-sonnet-4-5',
      firstTs: '2026-10-01T08:00:00Z',
      lastTs: '2026-10-01T09:00:00Z',
      userCount: 2,
      assistantCount: 2,
      realUserCount: 2,
      assistantTextCount: 2,
      sizeBytes: 2048,
      hasTranscript: true,
    };
    const remoteSession = {
      sessionId: 'remote-1',
      projectDir: 'remote-proj',
      cwd: '/home/ubuntu/train-pipeline',
      title: '远端训练任务排查',
      model: 'gpt-5-codex',
      firstTs: '2026-10-02T08:00:00Z',
      lastTs: '2026-10-02T09:30:00Z',
      userCount: 3,
      assistantCount: 3,
      realUserCount: 3,
      assistantTextCount: 3,
      sizeBytes: 4096,
      hasTranscript: true,
    };
    const remoteSessionV2 = {
      ...remoteSession,
      sessionId: 'remote-2',
      title: '重连后新会话',
      lastTs: '2026-10-02T10:00:00Z',
    };

    const sshHosts = mode === 'empty' ? [] : [LONG_HOST, LOGIN_HOST, DOWN_HOST];
    const statuses = new Map();
    const callbacks = new Map();
    const listeners = new Map();
    let nextId = 0;

    const emit = (event, payload) => {
      for (const [eventId, entry] of listeners) {
        if (entry.event === event) {
          callbacks.get(entry.handler)?.({ event, id: eventId, payload });
        }
      }
    };

    const state = window.__REMOTE_TEST__ = {
      LONG_HOST,
      LOGIN_HOST,
      DOWN_HOST,
      calls: [],
      holdLocalRead: false,
      releaseLocalRead: null,
      remoteCatalogVersion: 1,
      openSettings: () => emit('app-settings-requested', null),
      emit,
      setStatus: status => {
        statuses.set(status.host, status);
        emit('remote-host-status', status);
      },
      clearCalls: () => { state.calls.length = 0; },
    };

    window.isTauri = true;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    window.__TAURI_INTERNALS__ = {
      transformCallback: cb => { callbacks.set(++nextId, cb); return nextId; },
      invoke: async (command, args = {}) => {
        state.calls.push({ command, args: structuredClone(args) });
        if (command === 'plugin:event|listen') { listeners.set(++nextId, args); return nextId; }
        if (command === 'plugin:event|unlisten') { listeners.delete(args.eventId); return null; }
        if (command === 'set_config_guard' || command === 'set_delete_guard') return null;

        if (command === 'terminal_options') {
          return { available: ['terminal', 'ghostty'], automatic: 'terminal' };
        }
        if (command === 'list_ssh_hosts') {
          if (mode === 'error') throw Error('无法读取 SSH 配置：Permission denied');
          return structuredClone(sshHosts);
        }
        if (command === 'disconnect_remote_host') {
          statuses.delete(args.host);
          emit('remote-host-status', { host: args.host, state: 'idle', reconnecting: false });
          return null;
        }
        if (command === 'remote_host_statuses') {
          return [...statuses.values()];
        }
        if (command === 'connect_remote_host') {
          const next = { host: args.host, state: 'connecting', reconnecting: false };
          statuses.set(args.host, next);
          emit('remote-host-status', next);
          return null;
        }
        if (command === 'login_remote_host') {
          const waiting = { host: args.host, state: 'waitingLogin', reconnecting: false };
          statuses.set(args.host, waiting);
          emit('remote-host-status', waiting);
          return args.terminal === 'auto' ? 'terminal' : args.terminal;
        }
        if (command === 'cancel_remote_login') {
          const needs = {
            host: args.host,
            state: 'needsLogin',
            error: 'Permission denied (publickey,password).',
            reconnecting: false,
          };
          statuses.set(args.host, needs);
          emit('remote-host-status', needs);
          return null;
        }

        const host = args.host ?? null;
        if (command === 'list_agents') {
          if (host === LONG_HOST) {
            return [
              { id: 'codex', displayName: 'Codex', installed: true, supportsFork: true, supportsArchive: false, supportsArchivedSessions: false, dataDir: '/home/ubuntu/.codex', deletePolicy: 'trash' },
              { id: 'claude', displayName: 'Claude Code', installed: true, supportsFork: false, supportsArchive: false, supportsArchivedSessions: false, dataDir: '/home/ubuntu/.claude', deletePolicy: 'trash' },
            ];
          }
          if (host === LOGIN_HOST) {
            return [
              { id: 'codex', displayName: 'Codex', installed: true, supportsFork: true, supportsArchive: false, supportsArchivedSessions: false, dataDir: '/home/arm/.codex', deletePolicy: 'trash' },
            ];
          }
          return [
            { id: 'claude', displayName: 'Claude Code', installed: true, supportsFork: false, supportsArchive: false, supportsArchivedSessions: false, dataDir: '/Users/demo/.claude', deletePolicy: 'trash' },
            { id: 'codex', displayName: 'Codex', installed: true, supportsFork: true, supportsArchive: false, supportsArchivedSessions: false, dataDir: '/Users/demo/.codex', deletePolicy: 'trash' },
          ];
        }
        if (command === 'catalog') {
          if (host === LONG_HOST) {
            const sessions = state.remoteCatalogVersion >= 2 ? [remoteSessionV2, remoteSession] : [remoteSession];
            return {
              sessions,
              projects: [{ dirName: 'remote-proj', displayPath: '/home/ubuntu/train-pipeline', sessionCount: sessions.length, lastActivity: sessions[0].lastTs }],
              warnings: [],
            };
          }
          return {
            sessions: [localSession],
            projects: [{ dirName: 'local-proj', displayPath: '/Users/demo/local-app', sessionCount: 1, lastActivity: localSession.lastTs }],
            warnings: [],
          };
        }
        if (command === 'read_session') {
          if (host === null && state.holdLocalRead) {
            await new Promise(resolve => { state.releaseLocalRead = resolve; });
          }
          if (host === LONG_HOST) {
            return {
              meta: remoteSession,
              events: [{ type: 'user', uuid: 'r1', message: { content: '检查远端 GPU 训练日志' } }],
            };
          }
          return {
            meta: localSession,
            events: [{ type: 'user', uuid: 'l1', message: { content: '本地晚到响应不应显示在远端主机上' } }],
          };
        }
        if (command === 'watch_sessions') return null;
        if (command === 'validate_config_content') {
          return { valid: true, error: null };
        }
        if (command === 'get_config_workspace') {
          return {
            agent: args.agent,
            revision: host ? `rev-${host}` : 'rev-local',
            files: [{
              key: 'settings.json',
              label: 'settings.json',
              path: host ? '/home/ubuntu/.claude/settings.json' : '/Users/demo/.claude/settings.json',
              present: true,
              content: '{"model":"initial"}',
              revision: 'file-rev-1',
              validation: { valid: true, error: null },
            }],
            profiles: [],
            matchingProfiles: [],
            overview: { model: host ? 'gpt-5-codex' : 'claude-sonnet-4-5', provider: null, endpoint: null, mcpServers: [] },
            backups: [],
            warnings: [],
          };
        }
        if (command === 'usage_sync_status') {
          return {
            sequence: 1,
            revision: 1,
            updatedAt: Date.now(),
            syncing: [],
            recollecting: [],
            progress: null,
            failedAgents: [],
            unavailable: false,
          };
        }
        if (command === 'read_usage_summary') {
          return { rows: [], syncedAgents: ['claude', 'codex'], pricingRevision: 1 };
        }
        if (command === 'read_request_events') {
          const model = host === LONG_HOST ? 'remote-only-model' : 'local-only-model';
          const project = host === LONG_HOST ? '/home/ubuntu/secret-proj' : '/Users/demo/local-app';
          return {
            events: [],
            total: 0,
            page: 1,
            pageSize: args.query.limit ?? 50,
            revision: '1',
            filters: {
              models: { [model]: 3 },
              projects: { [project]: 3 },
              results: { success: 3 },
            },
          };
        }
        if (command === 'get_model_prices') {
          const model = host === LONG_HOST ? 'remote-only-model' : 'local-only-model';
          return {
            models: [{ model, provider: 'openai', requestCount: 3, price: null }],
            catalog: { revision: 1, exchangeRateCnyPerUsd: 7, customError: null, sources: [] },
          };
        }
        if (command === 'refresh_reference_prices') {
          emit('usage-pricing-updated', 2);
          emit('usage-pricing-updated', { host: LONG_HOST, payload: 2 });
          return { revision: 2, exchangeRateCnyPerUsd: 7, customError: null, sources: [] };
        }
        if (command === 'search_conversations') {
          return { hits: [], skipped: 0, cancelled: false };
        }
        return null;
      },
    };
  });

  // 1. 没有启用远程主机时，侧栏不渲染主机切换器，本机“打开数据目录”正常显示。
  await page.goto(baseURL);
  await page.locator('.session-card', { hasText: '本机调试会话' }).waitFor();
  assert.equal(await page.getByRole('combobox', { name: /^当前主机/ }).count(), 0);
  assert.equal(await page.getByRole('button', { name: '打开数据目录', exact: true }).count(), 1);
  console.log(`PASS 1: sidebar stays unchanged without enabled remote hosts (${engine})`);

  // 2. 设置弹窗里的远程主机复选列表，勾选后保存到前端偏好。
  await page.evaluate(() => window.__REMOTE_TEST__.openSettings());
  const settings = page.getByRole('dialog', { name: '设置' });
  await settings.getByRole('heading', { name: '远程主机' }).waitFor();

  const longHost = await page.evaluate(() => window.__REMOTE_TEST__.LONG_HOST);
  const loginHost = await page.evaluate(() => window.__REMOTE_TEST__.LOGIN_HOST);
  const downHost = await page.evaluate(() => window.__REMOTE_TEST__.DOWN_HOST);
  await settings.getByRole('checkbox', { name: longHost }).check();
  await settings.getByRole('checkbox', { name: loginHost }).check();
  await settings.getByRole('checkbox', { name: downHost }).check();
  await settings.getByRole('button', { name: '关闭', exact: true }).click();
  await settings.waitFor({ state: 'hidden' });
  console.log(`PASS 2: settings modal enables remote hosts in preferences (${engine})`);

  // 3. 侧栏出现主机切换器；验证主机可选、切换主机、host 透传与晚到响应丢弃。
  const hostTrigger = page.getByRole('combobox', { name: /^当前主机/ });
  const agentTrigger = page.getByRole('combobox', { name: '当前 Agent', exact: true });
  await hostTrigger.waitFor();

  await page.evaluate(() => {
    const { setStatus, LONG_HOST, LOGIN_HOST, DOWN_HOST } = window.__REMOTE_TEST__;
    setStatus({ host: LONG_HOST, state: 'connected', reconnecting: false, connectionId: 1 });
    setStatus({ host: LOGIN_HOST, state: 'connecting', reconnecting: false });
    setStatus({ host: DOWN_HOST, state: 'unreachable', error: 'ssh: connect to host lab-unreachable port 22: Operation timed out', reconnecting: false });
  });
  await hostTrigger.click();
  const hostMenu = page.getByRole('listbox', { name: '当前主机', exact: true });
  await hostMenu.waitFor();
  assert.deepEqual(
    await hostMenu.getByRole('option').allTextContents(),
    ['本机', longHost, loginHost, downHost],
  );
  await page.keyboard.press('Escape');

  const searchBox = page.getByRole('searchbox', { name: '搜索会话或正文' });
  await searchBox.fill('本机');
  await page.evaluate(() => { window.__REMOTE_TEST__.holdLocalRead = true; });
  await page.locator('.session-card-open').click();
  await page.getByText('正在读取会话…').waitFor();
  await page.evaluate(() => { window.__REMOTE_TEST__.clearCalls(); });

  await hostTrigger.click();
  await hostMenu.getByRole('option', { name: longHost }).click();
  await page.locator('.session-card', { hasText: '远端训练任务排查' }).waitFor();

  await page.evaluate(() => { window.__REMOTE_TEST__.releaseLocalRead?.(); });
  await page.waitForTimeout(100);
  assert.equal(await page.getByText('本地晚到响应不应显示在远端主机上').count(), 0, 'stale local response must not render');
  assert.equal(await searchBox.inputValue(), '');
  assert.equal(await page.getByRole('button', { name: '打开数据目录', exact: true }).count(), 0);
  assert.equal(await agentTrigger.getAttribute('value'), 'codex');
  await page.locator('.session-card-open', { hasText: '远端训练任务排查' }).click();
  await page.locator('.msg-text', { hasText: '检查远端 GPU 训练日志' }).waitFor();

  const remoteCalls = await page.evaluate(() => window.__REMOTE_TEST__.calls);
  for (const cmd of ['list_agents', 'catalog', 'read_session']) {
    const matched = remoteCalls.filter(call => call.command === cmd);
    assert.ok(matched.length > 0 && matched.every(call => call.args.host === longHost), `${cmd} must carry host=${longHost}`);
  }
  console.log(`PASS 3: host switching forwards host and drops stale responses (${engine})`);

  // 4. 事件按 { host, payload } 过滤 + 已连接后断线横幅与重连刷新。
  await page.evaluate(() => { window.__REMOTE_TEST__.emit('session-window-focus', true); });
  await page.waitForFunction(
    host => window.__REMOTE_TEST__.calls.some(c => c.command === 'watch_sessions' && c.args.host === host && c.args.agent === 'codex'),
    longHost,
  );
  const catalogsBefore = await page.evaluate(() =>
    window.__REMOTE_TEST__.calls.filter(c => c.command === 'catalog' && c.args.host === window.__REMOTE_TEST__.LONG_HOST).length,
  );
  await page.evaluate(() => {
    const watchCall = [...window.__REMOTE_TEST__.calls].reverse().find(c => c.command === 'watch_sessions' && c.args.agent === 'codex');
    window.__REMOTE_TEST__.emit('session-files-changed', { agent: 'codex', generation: watchCall.args.generation });
    window.__REMOTE_TEST__.emit('session-files-changed', { host: window.__REMOTE_TEST__.LOGIN_HOST, payload: { agent: 'codex', generation: watchCall.args.generation } });
  });
  await page.waitForTimeout(300);
  assert.equal(
    await page.evaluate(() => window.__REMOTE_TEST__.calls.filter(c => c.command === 'catalog' && c.args.host === window.__REMOTE_TEST__.LONG_HOST).length),
    catalogsBefore,
    'foreign host session-files-changed events must be ignored',
  );

  // 断线期间显示顶部横幅并保持内容挂载（不替换成全页状态面板），点击重试并通过新 connectionId 刷新。
  await page.evaluate(() => {
    window.__REMOTE_TEST__.setStatus({ host: window.__REMOTE_TEST__.LONG_HOST, state: 'connecting', reconnecting: true });
  });
  const banner = page.locator('.remote-disconnect-banner');
  await banner.waitFor();

  await page.evaluate(() => {
    window.__REMOTE_TEST__.clearCalls();
    window.__REMOTE_TEST__.setStatus({
      host: window.__REMOTE_TEST__.LONG_HOST,
      state: 'unreachable',
      error: 'Connection closed by remote host',
      reconnecting: false,
    });
  });
  await banner.getByText('Connection closed by remote host').waitFor();
  assert.equal(await page.locator('.remote-status-panel').count(), 0);
  assert.equal(await page.locator('.msg-text', { hasText: '检查远端 GPU 训练日志' }).count(), 1);
  await banner.getByRole('button', { name: '重试', exact: true }).click();
  await page.waitForFunction(
    host => window.__REMOTE_TEST__.calls.some(c => c.command === 'connect_remote_host' && c.args.host === host),
    longHost,
  );
  await page.evaluate(() => {
    window.__REMOTE_TEST__.remoteCatalogVersion = 2;
    window.__REMOTE_TEST__.setStatus({ host: window.__REMOTE_TEST__.LONG_HOST, state: 'connected', reconnecting: false, connectionId: 2 });
  });
  await banner.waitFor({ state: 'hidden' });
  await page.locator('.session-card', { hasText: '重连后新会话' }).waitFor();
  console.log(`PASS 4: disconnect banner preserves content and refreshes on new connectionId (${engine})`);

  // 5. 配置页断线保留未保存草稿、重连后重新加载并重新校验草稿；设置中停用当前主机走 protectConfig。
  await page.getByRole('button', { name: '配置', exact: true }).click();
  await page.getByRole('button', { name: '编辑', exact: true }).click();
  const configEditor = page.getByRole('textbox', { name: 'settings.json 配置内容' });
  await configEditor.waitFor();
  await page.evaluate(() => { window.__REMOTE_TEST__.clearCalls(); });
  await configEditor.fill('{"model":"unsaved-remote-draft"}');
  await page.waitForFunction(() => window.__REMOTE_TEST__.calls.some(c => c.command === 'set_config_guard' && c.args.dirty === true));

  await page.evaluate(() => {
    window.__REMOTE_TEST__.clearCalls();
    window.__REMOTE_TEST__.setStatus({
      host: window.__REMOTE_TEST__.LONG_HOST,
      state: 'unreachable',
      error: 'Broken pipe',
      reconnecting: false,
    });
  });
  await banner.getByText('Broken pipe').waitFor();
  assert.equal(await configEditor.isVisible(), true, 'config editor stays visible during disconnect');
  assert.equal(await configEditor.inputValue(), '{"model":"unsaved-remote-draft"}');
  assert.equal(
    await page.evaluate(() => window.__REMOTE_TEST__.calls.filter(c => c.command === 'set_config_guard' && c.args.dirty === false).length),
    0,
  );

  // 设置里尝试停用当前主机：点取消保留启用，点放弃修改才停用并调用 disconnect_remote_host。
  await page.evaluate(() => {
    window.__REMOTE_TEST__.clearCalls();
    window.__REMOTE_TEST__.openSettings();
  });
  await settings.getByRole('checkbox', { name: longHost }).click();
  const discardDialog = page.getByRole('dialog', { name: '放弃未保存的修改？' });
  await discardDialog.waitFor();
  await discardDialog.getByRole('button', { name: '取消', exact: true }).click();
  await discardDialog.waitFor({ state: 'hidden' });
  assert.equal(await settings.getByRole('checkbox', { name: longHost }).isChecked(), true);
  await settings.getByRole('button', { name: '关闭', exact: true }).click();
  await settings.waitFor({ state: 'hidden' });

  // 重连后（connectionId=3）重新加载配置元数据并重新校验保留的草稿。
  await page.evaluate(() => {
    window.__REMOTE_TEST__.clearCalls();
    window.__REMOTE_TEST__.setStatus({ host: window.__REMOTE_TEST__.LONG_HOST, state: 'connected', reconnecting: false, connectionId: 3 });
  });
  await banner.waitFor({ state: 'hidden' });
  await page.waitForFunction(() =>
    window.__REMOTE_TEST__.calls.some(c => c.command === 'get_config_workspace' && c.args.host === window.__REMOTE_TEST__.LONG_HOST)
    && window.__REMOTE_TEST__.calls.some(c => c.command === 'validate_config_content' && c.args.host === window.__REMOTE_TEST__.LONG_HOST),
  );
  assert.equal(await configEditor.inputValue(), '{"model":"unsaved-remote-draft"}');

  // 确认放弃并停用当前主机：调用 disconnect_remote_host 并回退本机。
  await page.evaluate(() => {
    window.__REMOTE_TEST__.clearCalls();
    window.__REMOTE_TEST__.openSettings();
  });
  await settings.getByRole('checkbox', { name: longHost }).click();
  await discardDialog.waitFor();
  await discardDialog.getByRole('button', { name: '放弃修改', exact: true }).click();
  await discardDialog.waitFor({ state: 'hidden' });
  await page.waitForFunction(() => window.__REMOTE_TEST__.calls.some(
    c => c.command === 'disconnect_remote_host' && c.args.host === window.__REMOTE_TEST__.LONG_HOST,
  ));
  await settings.getByRole('checkbox', { name: longHost }).check();
  await settings.getByRole('button', { name: '关闭', exact: true }).click();
  await settings.waitFor({ state: 'hidden' });
  console.log(`PASS 5: config draft survives disconnect, revalidates on reconnect, and guards host disable (${engine})`);

  // 6. 远端用量页：价格刷新走本机，远端靠带 host 的 usage-pricing-updated 事件刷新；请求筛选不写 localStorage。
  await page.evaluate(() => {
    window.__REMOTE_TEST__.setStatus({ host: window.__REMOTE_TEST__.LONG_HOST, state: 'connected', reconnecting: false, connectionId: 4 });
  });
  await hostTrigger.click();
  await hostMenu.getByRole('option', { name: longHost }).click();
  await page.getByRole('button', { name: '用量', exact: true }).click();
  await page.getByRole('tab', { name: '模型价格' }).click();
  await page.getByText('remote-only-model').waitFor();
  await page.evaluate(() => { window.__REMOTE_TEST__.clearCalls(); });
  await page.getByRole('button', { name: '更新参考价', exact: true }).click();
  await page.waitForFunction(() =>
    window.__REMOTE_TEST__.calls.some(c => c.command === 'refresh_reference_prices' && c.args.host === undefined)
    && window.__REMOTE_TEST__.calls.some(c => c.command === 'get_model_prices' && c.args.host === window.__REMOTE_TEST__.LONG_HOST),
  );

  await page.getByRole('tab', { name: '请求记录' }).click();
  await page.getByRole('combobox', { name: '模型', exact: true }).click();
  await page.getByRole('listbox', { name: '模型', exact: true }).getByRole('option', { name: 'remote-only-model' }).click();
  await page.waitForFunction(() => window.__REMOTE_TEST__.calls.some(
    c => c.command === 'read_request_events'
      && c.args.host === window.__REMOTE_TEST__.LONG_HOST
      && c.args.query?.model === 'remote-only-model',
  ));
  const storedPrefs = await page.evaluate(() => localStorage.getItem('agent-session-manager.ui-preferences.v1') ?? '');
  assert.equal(storedPrefs.includes('remote-only-model'), false);
  await page.getByRole('button', { name: '会话', exact: true }).click();
  console.log(`PASS 6: usage pricing events filter by host and remote request filters stay out of localStorage (${engine})`);

  // 7. 首次连接的状态面板（connecting/deploying、needsLogin/waitingLogin、unreachable）及三页统一。
  await hostTrigger.click();
  await hostMenu.getByRole('option', { name: loginHost }).click();
  await page.locator('.remote-status-panel').getByText(`正在连接 ${loginHost}…`).waitFor();
  await page.evaluate(() => {
    window.__REMOTE_TEST__.setStatus({ host: window.__REMOTE_TEST__.LOGIN_HOST, state: 'connecting', phase: 'deploying', reconnecting: false });
  });
  await page.locator('.remote-status-panel').getByText('首次连接，正在上传助手程序…').waitFor();
  await page.getByRole('button', { name: '配置', exact: true }).click();
  await page.locator('.remote-status-panel').getByText('首次连接，正在上传助手程序…').waitFor();
  await page.getByRole('button', { name: '会话', exact: true }).click();

  await page.evaluate(() => {
    window.__REMOTE_TEST__.clearCalls();
    window.__REMOTE_TEST__.setStatus({
      host: window.__REMOTE_TEST__.LOGIN_HOST,
      state: 'needsLogin',
      error: 'Host key verification failed.',
      reconnecting: false,
    });
  });
  await page.locator('.remote-status-panel').getByRole('heading', { name: `${loginHost} 需要登录` }).waitFor();
  await page.getByRole('button', { name: '在终端中登录', exact: true }).click();
  await page.locator('.remote-status-panel').getByText('等待在终端中完成登录…').waitFor();
  await page.getByRole('button', { name: '取消', exact: true }).click();
  await page.locator('.remote-status-panel').getByRole('heading', { name: `${loginHost} 需要登录` }).waitFor();

  await hostTrigger.click();
  await hostMenu.getByRole('option', { name: downHost }).click();
  await page.locator('.remote-status-panel').getByRole('heading', { name: `无法连接 ${downHost}` }).waitFor();
  await page.evaluate(() => { window.__REMOTE_TEST__.clearCalls(); });
  await page.getByRole('button', { name: '重试', exact: true }).click();
  await page.waitForFunction(
    host => window.__REMOTE_TEST__.calls.some(c => c.command === 'connect_remote_host' && c.args.host === host),
    downHost,
  );
  console.log(`PASS 7: first-connect status panels and login/retry actions work (${engine})`);

  // 8. 持久化选中的远程主机在重新加载时自动连接；设置弹窗处理空列表与读取错误。
  await hostTrigger.click();
  await hostMenu.getByRole('option', { name: longHost }).click();
  await page.reload();
  await page.waitForFunction(
    host => window.__REMOTE_TEST__.calls.some(c => c.command === 'connect_remote_host' && c.args.host === host),
    longHost,
  );

  await page.goto(`${baseURL}?mode=empty`);
  await page.evaluate(() => { localStorage.removeItem('agent-session-manager.ui-preferences.v1'); });
  await page.reload();
  await page.locator('.session-card', { hasText: '本机调试会话' }).waitFor();
  await page.evaluate(() => window.__REMOTE_TEST__.openSettings());
  await settings.getByText('未在 ~/.ssh/config 中找到可用的 Host 别名。').waitFor();
  await settings.getByRole('button', { name: '关闭', exact: true }).click();

  await page.goto(`${baseURL}?mode=error`);
  await page.locator('.session-card', { hasText: '本机调试会话' }).waitFor();
  await page.evaluate(() => window.__REMOTE_TEST__.openSettings());
  await settings.getByRole('alert').filter({ hasText: 'Permission denied' }).waitFor();
  await settings.getByRole('button', { name: '关闭', exact: true }).click();
  console.log(`PASS 8: auto-connect on reload and settings empty/error states work (${engine})`);

  await page.screenshot({ path: path.join(artifactDir, `remote-hosts-${engine}.png`) });
  assert.deepEqual(errors, []);
  console.log(`PASS: remote hosts UI end-to-end suite (${engine})`);
} finally {
  await browser.close();
}
