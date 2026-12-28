import assert from 'node:assert/strict';
import { chromium, webkit } from 'playwright';
import { baseURL, engine } from '../helpers/browser.mjs';
import { chooseOption } from '../helpers/dropdown.mjs';

const browser = engine === 'webkit' ? await webkit.launch() : await chromium.launch({ channel: 'chrome' });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => {
    window.isTauri = true;
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
    const callbacks = new Map();
    const listeners = new Map();
    let id = 0;
    const state = window.__TERMINAL_TEST__ = { requests: [], fail: false, copied: null, integrationCalls: [],
      integrations: ['codex', 'claude', 'pi', 'opencode'].map(agent => ({ agent, enabled: false, path: `/Users/demo/${agent}/usage` })) };
    const session = { sessionId: 'fixture', projectDir: 'fixture', cwd: '/tmp/会话 demo', title: '测试恢复',
      realUserCount: 1, userCount: 1, assistantTextCount: 0, assistantCount: 0, hasTranscript: true };
    state.settings = () => {
      for (const [eventId, { event, handler }] of listeners) {
        if (event === 'app-settings-requested') callbacks.get(handler)({ event, id: eventId, payload: null });
      }
    };
    window.__TAURI_INTERNALS__ = {
      transformCallback: callback => { callbacks.set(++id, callback); return id; },
      invoke: async (command, args = {}) => {
        switch (command) {
          case 'plugin:event|listen': listeners.set(++id, args); return id;
          case 'plugin:event|unlisten': listeners.delete(args.eventId); return null;
          case 'list_agents': return [{ id: 'qoder', displayName: 'Qoder', installed: true, supportsFork: true, deletePolicy: 'trash' }];
          case 'catalog': return { sessions: [session], projects: [], warnings: [] };
          case 'read_session': return { meta: session, events: [{ type: 'user', message: { content: 'Fixture' } }] };
          case 'terminal_options':
            if (location.search.includes('terminal-query-failed')) throw Error('Workspace lookup failed: internal diagnostic');
            return { available: location.search.includes('no-ghostty') ? ['terminal'] : ['terminal', 'ghostty'], automatic: 'terminal' };
          case 'list_usage_integrations': return structuredClone(state.integrations);
          case 'set_usage_integration': {
            state.integrationCalls.push(args);
            const integration = state.integrations.find(item => item.agent === args.agent);
            integration.enabled = args.enabled;
            return { ...integration };
          }
          case 'resume_in_terminal':
            state.requests.push(args);
            if (state.fail) throw Error('选定的终端已不可用');
            return args.terminal === 'auto' ? 'terminal' : args.terminal;
          case 'resume_command': return args.fork ? 'qoder --resume fixture --fork-session' : 'qoder --resume fixture';
          case 'plugin:clipboard-manager|write_text': state.copied = args.text; return null;
          default: return null;
        }
      },
    };
  });
  await page.goto(baseURL);
  const resume = async terminal => {
    await page.locator('.session-card-open').hover();
    await page.getByRole('button', { name: '在终端恢复（测试恢复）' }).click();
    await page.waitForFunction(terminal => window.__TERMINAL_TEST__.requests.some(request => request.terminal === terminal), terminal);
    // Let the successful native response and any resulting UI update render.
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    assert.equal(await page.locator('.toast').count(), 0, 'successful handoff should not show a toast');
    assert.equal(await page.getByRole('dialog').count(), 0);
  };
  await resume('auto');
  const settings = page.getByRole('dialog', { name: '设置' });
  const label = '恢复会话使用的终端';
  const selector = settings.getByRole('combobox', { name: label });
  const openSettings = async () => {
    await page.evaluate(() => window.__TERMINAL_TEST__.settings());
    await selector.waitFor();
  };
  await openSettings();
  // The selector stays disabled until the terminal options arrive.
  await selector.and(page.locator(':enabled')).waitFor();
  assert.equal(await selector.locator('.dropdown-value > span').first().textContent(), '自动（当前：Terminal）');
  assert.equal(await settings.locator('.settings-terminal').locator('p, .notice').count(), 0, 'normal settings need no explanatory text below the selector');

  const viewport = page.viewportSize();
  await page.setViewportSize({ width: 640, height: 420 });
  await page.waitForFunction(() => innerWidth === 640 && innerHeight === 420);
  const codex = settings.getByRole('listitem', { name: 'Codex', exact: true });
  const integrationButton = action => codex.getByRole('button', { name: `${action} Codex 临时会话用量`, exact: true });
  const integrationCalls = () => page.evaluate(() => window.__TERMINAL_TEST__.integrationCalls);
  await integrationButton('启用').waitFor();
  assert.equal(await settings.evaluate(el => el.scrollTop), 0, 'loading integrations keeps the settings at the top');
  await integrationButton('启用').click();
  const confirm = codex.getByRole('button', { name: '确认启用', exact: true });
  assert.ok(await confirm.evaluate(el => {
    const button = el.getBoundingClientRect(), dialog = el.closest('[role="dialog"]').getBoundingClientRect();
    return button.top >= dialog.top && button.bottom <= dialog.bottom;
  }), 'expanding a source reveals its confirmation');
  await integrationButton('取消').click();
  assert.equal(await confirm.count(), 0);
  assert.deepEqual(await integrationCalls(), [], 'nothing is installed before confirmation');
  await integrationButton('启用').click();
  await confirm.click();
  await codex.getByText('已安装', { exact: true }).waitFor();
  assert.equal(await settings.getByText('已安装', { exact: true }).count(), 1);
  await integrationButton('移除').click();
  await integrationButton('启用').waitFor();
  assert.equal(await codex.getByText('已安装', { exact: true }).count(), 0);
  assert.deepEqual(await integrationCalls(), [{ agent: 'codex', enabled: true }, { agent: 'codex', enabled: false }]);
  await page.setViewportSize(viewport);

  await chooseOption(page, label, 'ghostty');
  await settings.getByRole('button', { name: '关闭', exact: true }).click();
  await page.reload();
  await resume('ghostty');
  assert.deepEqual(await page.evaluate(() => window.__TERMINAL_TEST__.requests), [
    { agent: 'qoder', sessionId: 'fixture', cwd: '/tmp/会话 demo', fork: false, terminal: 'ghostty' },
  ]);

  await page.goto(new URL('?no-ghostty', baseURL).href);
  await page.locator('.session-card-open').click();
  await page.evaluate(() => { window.__TERMINAL_TEST__.fail = true; });
  const fork = page.getByRole('button', { name: '分叉会话', exact: true });
  await fork.click();
  const failure = page.getByRole('dialog', { name: '无法在终端分叉会话' });
  await failure.getByText('选定的终端已不可用', { exact: false }).waitFor();
  await failure.getByRole('button', { name: '复制分叉命令', exact: true }).click();
  await page.waitForFunction(() => window.__TERMINAL_TEST__.copied === 'qoder --resume fixture --fork-session');
  await failure.getByRole('button', { name: '终端设置…', exact: true }).click();
  await selector.waitFor();
  await settings.getByText('Ghostty 不可用', { exact: true }).waitFor();
  await chooseOption(page, label, 'terminal');
  assert.equal(await selector.getAttribute('value'), 'terminal');

  await page.goto(new URL('?terminal-query-failed', baseURL).href);
  await page.locator('.session-card-open').waitFor();
  await openSettings();
  const queryError = settings.getByRole('alert');
  await queryError.waitFor();
  assert.equal(await queryError.textContent(), '无法查询终端');
  assert.deepEqual(errors, []);
  console.log(`PASS: native settings, persisted terminal choices, opt-in usage integrations, silent success and failure fallback (${engine})`);
} finally {
  await browser.close();
}
