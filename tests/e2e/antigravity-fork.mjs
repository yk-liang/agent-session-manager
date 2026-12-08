import { engine, baseURL } from '../helpers/browser.mjs';
import { chromium, webkit } from 'playwright';
import assert from 'node:assert/strict';

let browser;
try {
  browser = engine === 'webkit' ? await webkit.launch({ headless: true }) : await chromium.launch({ channel: 'chrome', headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));

  await page.addInitScript(() => {
    const projectDir = '-Users-demo-project';
    const cwd = '/Users/demo/project';
    const makeSession = (sessionId, title, fork, archived = false) => ({
      sessionId,
      projectDir,
      cwd,
      title,
      model: 'gemini-pro',
      version: null,
      client: 'antigravity',
      gitBranch: null,
      entrypoint: 'antigravity',
      fork,
      firstTs: '2026-12-08T09:00:00.000Z',
      lastTs: '2026-12-08T09:10:00.000Z',
      userCount: 1,
      assistantCount: 1,
      realUserCount: 1,
      assistantTextCount: 1,
      sizeBytes: 4096,
      hasTranscript: true,
      archived,
    });
    const sessions = [
      makeSession('parent-1', '主会话标题', undefined),
      makeSession('sq-1', '侧问自己的提问', { kind: 'sideQuestion', parentId: 'parent-1' }),
      makeSession('br-1', '分支会话标题', { kind: 'branch', parentId: 'parent-1' }),
      makeSession('arch-1', '桌面端已归档会话', undefined, true),
    ];
    const details = {
      'arch-1': {
        meta: sessions[3],
        inherited: 0,
        events: [
          { uuid: 'arch-1:0', type: 'user', message: { role: 'user', content: [{ type: 'text', text: '归档会话提问' }] } },
          { uuid: 'arch-1:1', type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: '归档会话回答' }] } },
        ],
      },
      'sq-1': {
        meta: sessions[1],
        inherited: 2,
        events: [
          { uuid: 'sq-1:0', type: 'user', message: { role: 'user', content: [{ type: 'text', text: '父会话共同提问' }] } },
          { uuid: 'sq-1:1', type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: '父会话共同回答' }] } },
          { uuid: 'sq-1:2', type: 'context', context: { kind: 'side_question_boundary', label: 'side question 边界说明', summary: '共同历史到此结束' }, message: { role: 'system', content: 'Above is the conversation history from the parent conversation; what follows is a side question (/btw).' } },
          { uuid: 'sq-1:3', type: 'user', message: { role: 'user', content: [{ type: 'text', text: '侧问自己的提问' }] } },
          { uuid: 'sq-1:4', type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: '侧问自己的回答' }] } },
        ],
      },
      'br-1': {
        meta: sessions[2],
        inherited: 2,
        events: [
          { uuid: 'br-1:0', type: 'user', message: { role: 'user', content: [{ type: 'text', text: '父会话共同提问' }] } },
          { uuid: 'br-1:1', type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: '父会话共同回答' }] } },
          { uuid: 'br-1:2', type: 'context', context: { kind: 'fork_notice', label: 'branch 分叉说明', summary: '共同历史到此结束' }, message: { role: 'system', content: '<fork_notice>\nThis conversation was branched from a previous conversation (ID: parent-1).' } },
          { uuid: 'br-1:3', type: 'user', message: { role: 'user', content: [{ type: 'text', text: '分支新增提问' }] } },
          { uuid: 'br-1:4', type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: '分支新增回答' }] } },
        ],
      },
    };
    window.__TAURI_INTERNALS__ = {
      transformCallback: cb => cb,
      invoke: async (cmd, args = {}) => {
        if (cmd === 'list_agents') {
          return [{ id: 'antigravity', displayName: 'Antigravity', installed: true, supportsFork: false, supportsArchive: false, supportsArchivedSessions: true, deletePolicy: 'readOnly' }];
        }
        if (cmd === 'catalog') {
          const visible = args.includeArchived ? sessions : sessions.filter(s => !s.archived);
          return {
            projects: [{ dirName: projectDir, displayPath: cwd, sessionCount: visible.length, lastActivity: '2026-12-08T09:10:00.000Z' }],
            sessions: visible,
            warnings: [],
          };
        }
        if (cmd === 'read_session') return structuredClone(details[args.sessionId]);
        return null;
      },
    };
  });

  await page.goto(baseURL);
  const card = title => page.locator('.session-card').filter({ has: page.getByText(title, { exact: true }) });
  assert.equal(await card('主会话标题').locator('.session-fork-label').count(), 0);

  for (const [title, label, boundaryLabel, ownPrompt] of [
    ['侧问自己的提问', 'side question', 'side question 边界说明', '侧问自己的提问'],
    ['分支会话标题', 'branch', 'branch 分叉说明', '分支新增提问'],
  ]) {
    const row = card(title);
    const badge = row.locator('.session-card-path .session-fork-label');
    assert.deepEqual(await badge.allTextContents(), [label]);
    assert.equal(await badge.locator('svg.ui-icon').count(), 1);
    assert.ok((await row.getAttribute('title')).includes('源会话 parent-1'));
    await row.locator('.session-card-open').click();

    const detailBtn = page.locator('.fork-line').getByRole('button', { name: `${label}：展开共同历史（2 条消息）`, exact: true });
    await detailBtn.waitFor();
    assert.equal(await detailBtn.getAttribute('aria-expanded'), 'false');
    assert.equal(await page.locator('.detail-body').getByText('父会话共同提问', { exact: true }).count(), 0);

    const toc = page.locator('nav.toc');
    const tocBtn = toc.locator('.toc-fork').getByRole('button');
    assert.equal(await tocBtn.getAttribute('aria-expanded'), 'false');
    assert.equal(await tocBtn.textContent(), `${label}展开`);
    assert.equal(await tocBtn.locator('.fork-kind svg.ui-icon').count(), 1);
    assert.ok(await tocBtn.evaluate(el => el.scrollWidth <= el.clientWidth + 1), `${label} 导览胶囊不应水平溢出`);

    // 直接从右侧对话导览展开并收起共同历史。
    await tocBtn.click();
    await page.locator('.detail-body').getByText('父会话共同提问', { exact: true }).waitFor();
    assert.equal(await tocBtn.getAttribute('aria-expanded'), 'true');
    assert.equal(await tocBtn.textContent(), `${label}收起`);
    assert.deepEqual(await toc.locator('.toc-list > li').allTextContents(), ['父会话共同提问', `${label}收起`, `#01${ownPrompt}`]);

    // 开启「上下文」核对边界说明展示。
    const context = page.getByRole('checkbox', { name: '上下文', exact: true });
    await context.check();
    await page.getByRole('button', { name: `${boundaryLabel} 共同历史到此结束` }).waitFor();
    await context.uncheck();

    await tocBtn.click();
    await page.locator('.detail-body').getByText('父会话共同提问', { exact: true }).waitFor({ state: 'detached' });
    assert.equal(await detailBtn.getAttribute('aria-expanded'), 'false');
  }

  // 验证只读已归档过滤：默认隐藏，勾选「已归档」后展示丝带和详情标签，且不提供写操作归档按钮。
  const archiveFilter = page.getByRole('checkbox', { name: '已归档', exact: true });
  const archivedCard = page.locator('.session-card.archived');
  assert.equal(await archivedCard.count(), 0);
  await archiveFilter.check();
  await archivedCard.getByText('桌面端已归档会话', { exact: true }).click();
  await page.locator('.detail-title').filter({ hasText: /^桌面端已归档会话$/ }).waitFor();
  assert.equal(await page.locator('.detail-header .status-tag').getByText('已归档', { exact: true }).count(), 1);
  assert.equal(await page.locator('.detail-header').getByRole('button', { name: /归档/ }).count(), 0);
  assert.equal(await archivedCard.locator('.session-card-actions').count(), 0);
  await archiveFilter.uncheck();
  await archivedCard.waitFor({ state: 'hidden' });

  assert.deepEqual(errors, []);
  console.log(`PASS: Antigravity side question, branch badges, fork capsules, outline toggle, boundary context, and archived filter (${engine})`);
} finally {
  await browser?.close();
}
