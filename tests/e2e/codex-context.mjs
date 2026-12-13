import { engine, baseURL, artifactDir } from '../helpers/browser.mjs';
import { chromium, webkit } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';

const dir = mkdtempSync(path.join(tmpdir(), 'asm-codex-context-'));
const exported = path.join(dir, 'fixture.json');
let browser;
try {
  const run = await promisify(execFile)('cargo', ['test', '-p', 'asm-core', '--offline', '--locked',
    'context_is_preserved_without_polluting_counts_titles_search_or_event_identity', '--', '--nocapture'], {
    cwd: path.resolve('src-tauri'), env: { ...process.env, ASM_CODEX_CONTEXT_EXPORT: exported }, timeout: 180000,
  });
  assert.match(run.stdout, /1 passed/);
  const fixture = JSON.parse(readFileSync(exported, 'utf8'));
  browser = engine === 'webkit' ? await webkit.launch({ headless: true }) : await chromium.launch({ channel: 'chrome', headless: true });
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  await page.addInitScript(fixture => {
    window.__CONTEXT_CALLS__ = [];
    window.__HIERARCHY__ = sessionStorage.getItem('codex-hierarchy') === 'true';
    const archived = new Set();
    let deleted = new Set();
    window.__TAURI_INTERNALS__ = { transformCallback: cb => cb, invoke: async (cmd, args = {}) => {
      window.__CONTEXT_CALLS__.push({ cmd, args });
      if (cmd === 'list_agents') return [{ id: 'codex', displayName: 'Codex', installed: true, supportsArchive: true, supportsArchivedSessions: true, supportsEmptySessionCleanup: true, deletePolicy: 'permanent' }];
      if (cmd === 'catalog') {
        const catalog = structuredClone(args.includeEmpty ? fixture.all : fixture.catalog);
        if (window.__HIERARCHY__) {
          const original = catalog.sessions[0];
          const row = (sessionId, title, parentId, options = {}) => ({
            ...original, sessionId, title, archived: false,
            codex: { source: options.source ?? (parentId ? 'subagent' : 'exec'), canResume: !parentId, empty: false,
              forkedFromId: options.forkedFromId, sideChat: options.sideChat },
            subagent: parentId ? { parentId, parent: { sessionId: parentId, projectDir: original.projectDir }, orphan: options.orphan ?? false } : undefined,
          });
          catalog.sessions = [
            row('main', '父任务', undefined, { source: 'cli' }),
            row('child', '一级子任务', 'main'),
            row('leaf', '二级子任务', 'child', { forkedFromId: 'child' }),
            row('orphan', '孤儿任务', 'missing', { orphan: true }),
            row('exec', '独立执行', undefined),
            row('side', '侧聊样例', undefined, { source: 'vscode', sideChat: true, forkedFromId: 'main' }),
            row('fork', '普通分支样例', undefined, { source: 'vscode', forkedFromId: 'main' }),
            row('fork-child', '分支派生的子任务', 'fork'),
          ].filter(session => !deleted.has(session.sessionId));
          catalog.projects = [{ ...fixture.catalog.projects[0], sessionCount: catalog.sessions.length }];
          window.__HIERARCHY_ROWS__ = catalog.sessions;
          return catalog;
        }
        for (const session of catalog.sessions) session.archived = archived.has(session.sessionId);
        if (!args.includeArchived) catalog.sessions = catalog.sessions.filter(session => !session.archived);
        for (const project of catalog.projects) project.sessionCount = catalog.sessions.filter(session => session.projectDir === project.dirName).length;
        catalog.projects = catalog.projects.filter(project => project.sessionCount);
        return catalog;
      }
      if (cmd === 'read_session') {
        if (window.__HIERARCHY__ && ['side', 'fork'].includes(args.sessionId)) return {
          meta: window.__HIERARCHY_ROWS__.find(row => row.sessionId === args.sessionId),
          events: [
            { type: 'user', message: { content: '共同提问' } },
            ...(args.sessionId === 'side'
              ? [fixture.details[0].events.find(event => event.context?.kind === 'side_chat_boundary')]
              : []),
            { type: 'user', message: { content: '本会话自己的提问' } },
          ],
          inherited: 1,
        };
        if (window.__HIERARCHY__) return {
          meta: window.__HIERARCHY_ROWS__.find(row => row.sessionId === args.sessionId),
          events: [
            ...(args.sessionId === 'leaf' ? [
              { type: 'user', message: { content: '父会话的提问' } },
              { type: 'assistant', message: { content: '父会话的回答' } },
              { type: 'agent', agent: { kind: 'task', from: '/root/child', to: '/root/child/leaf', encrypted: true }, message: { content: [] } },
            ] : []),
            { type: 'assistant', message: { content: '子会话正文样例' } },
          ],
          inherited: args.sessionId === 'leaf' ? 2 : 0,
        };
        const detail = structuredClone(fixture.details.find(d => d.meta.sessionId === args.sessionId));
        detail.meta.archived = archived.has(args.sessionId);
        return detail;
      }
      if (cmd === 'delete_sessions' && window.__HIERARCHY__) {
        deleted = new Set(['main', 'child', 'leaf']);
        const removed = window.__HIERARCHY_ROWS__.filter(row => deleted.has(row.sessionId))
          .map(({ sessionId, projectDir }) => ({ sessionId, projectDir }));
        return { removed, failures: [] };
      }
      if (cmd === 'set_session_archived') {
        if (args.archived) archived.add(args.sessionId);
        else archived.delete(args.sessionId);
        return null;
      }
      if (cmd === 'search_conversations') return args.query === 'visible needle' ? fixture.search : { hits: [], skipped: 0, cancelled: false };
      return null;
    } };
  }, fixture);
  await page.goto(baseURL);
  await page.locator('.session-card').click();
  await page.locator('.detail-body').getByText('First actual request', { exact: true }).waitFor();
  assert.equal(await page.getByRole('button', { name: '清理空会话', exact: true }).isVisible(), true);
  const context = page.getByRole('checkbox', { name: '上下文', exact: true });
  assert.equal(await context.isChecked(), false);
  assert.equal(await page.locator('.collapsible.context').count(), 0);
  assert.equal(await page.locator('.toc-item').count(), 2);
  assert.equal(await page.locator('.detail-body').getByText(/runtime-only-needle/).count(), 0);
  assert.equal(await page.locator('.detail-body').getByText(/project-only-needle/).count(), 0);
  assert.ok((await page.locator('.detail-body').textContent()).includes('Second actual request: explain <external_codex_apps_open_page>'));
  await page.screenshot({ path: path.join(artifactDir, `codex-context-hidden-${engine}.png`) });
  console.log(`PASS: runtime instructions and Page state are hidden by default; real prompts and two-entry TOC remain (${engine})`);

  await context.check();
  const projectRules = page.locator('.collapsible.context').filter({
    has: page.getByRole('button', { name: '项目指令 AGENTS.md', exact: true }),
  });
  const toggleProject = projectRules.getByRole('button');
  assert.equal(await toggleProject.getAttribute('aria-expanded'), 'false');
  await toggleProject.click();
  assert.match(await projectRules.locator('.code').textContent(), /^# AGENTS\.md instructions[\s\S]*project-only-needle/);
  assert.equal(await page.locator('.msg.user').filter({ hasText: 'project-only-needle' }).count(), 0);
  assert.equal(await page.locator('.toc-title .status-tag').textContent(), '2 条提问');
  await toggleProject.click();
  const developer = page.getByRole('button', { name: '开发者指令', exact: true });
  await developer.waitFor();
  assert.equal(await developer.getAttribute('aria-expanded'), 'false');
  await developer.click();
  await page.locator('.collapsible.context .collapsible-body').getByText('Runtime instructions: runtime-only-needle', { exact: true }).waitFor();
  await developer.click();
  const pageState = page.locator('.collapsible.context').filter({ has: page.getByRole('button', { name: '页面上下文 未打开页面', exact: true }) }).first();
  await pageState.getByRole('button').click();
  assert.equal(await pageState.locator('.code').textContent(), '<external_codex_apps_open_page>{"page_id":null}</external_codex_apps_open_page>');
  await page.getByRole('checkbox', { name: 'Markdown', exact: true }).check();
  assert.ok((await pageState.locator('.code').textContent()).includes('<external_codex_apps_open_page>'));
  await pageState.getByRole('button').click();
  assert.equal(await page.locator('.toc-item').count(), 2);
  await page.waitForFunction(() => {
    const rows = [...document.querySelectorAll('.event-group')];
    return rows.every((row, i) => i === 0 || Math.abs(row.getBoundingClientRect().top - rows[i - 1].getBoundingClientRect().bottom - 8) < 1);
  });
  await page.screenshot({ path: path.join(artifactDir, `codex-context-expanded-${engine}.png`) });
  console.log(`PASS: optional context rows have readable Page summaries and preserve expandable original records (${engine})`);

  await context.uncheck();
  await page.getByRole('searchbox').fill('visible needle');
  await page.locator('.session-search-snippet').waitFor();
  await page.locator('.session-card').click();
  await page.locator('.search-target mark').waitFor();
  assert.equal(await page.locator('.search-target mark').textContent(), 'visible needle');
  assert.equal(await page.locator('.collapsible.context').count(), 0);
  await page.getByRole('searchbox').fill('runtime-only-needle');
  await page.waitForFunction(() => window.__CONTEXT_CALLS__.some(c => c.cmd === 'search_conversations' && c.args.query === 'runtime-only-needle')
    && document.querySelectorAll('.session-card').length === 0);
  console.log(`PASS: hidden context does not enter conversation search; result indices still locate the right answer (${engine})`);

  await page.getByRole('searchbox').fill('');
  await page.getByRole('checkbox', { name: '空会话', exact: true }).check();
  await page.waitForFunction(() => document.querySelectorAll('.session-card').length === 2);
  const index = fixture.all.sessions.findIndex(s => s.sessionId === 'context-only');
  await page.locator('.session-card').nth(index).click();
  await page.getByText('勾选「上下文」查看运行记录。', { exact: true }).waitFor();
  assert.equal(await page.locator('.toc-item').count(), 0);
  await context.check();
  await page.waitForFunction(() => document.querySelectorAll('.collapsible.context').length === 3);
  await page.setViewportSize({ width: 960, height: 760 });
  assert.ok(await page.locator('.detail-header').evaluate(el => el.scrollWidth <= el.clientWidth + 1));

  const showEmpty = page.getByRole('checkbox', { name: '空会话', exact: true });
  const showArchived = page.getByRole('checkbox', { name: '已归档', exact: true });
  const emptyBounds = await showEmpty.boundingBox();
  const archiveBounds = await showArchived.boundingBox();
  assert.ok(archiveBounds.x > emptyBounds.x && archiveBounds.y === emptyBounds.y);
  assert.equal(await showArchived.isChecked(), false);
  const archive = page.locator('.detail-actions').getByRole('button', { name: '归档', exact: true });
  assert.equal(await archive.locator('svg').count(), 0, '详情工具栏的归档按钮与同排文本按钮一致');
  await archive.click();
  const archivedCard = page.locator('.session-card.archived');
  await page.locator('.placeholder').waitFor();
  await showArchived.check();
  await archivedCard.locator('.archived-ribbon').getByText('已归档', { exact: true }).waitFor();
  await showEmpty.uncheck();
  await archivedCard.waitFor({ state: 'hidden' });
  await showEmpty.check();
  await archivedCard.getByRole('button', { name: /空会话/ }).first().click();
  await page.locator('.detail-header').getByText('已归档', { exact: true }).waitFor();
  await showArchived.uncheck();
  await page.locator('.placeholder').waitFor();
  await showArchived.check();
  await archivedCard.hover();
  const restore = archivedCard.getByRole('button', { name: /^取消归档/ });
  await restore.hover();
  await restore.getByText('取消归档', { exact: true }).waitFor();
  await restore.click();
  await archivedCard.waitFor({ state: 'hidden' });
  await showArchived.uncheck();
  await page.waitForFunction(() => document.querySelectorAll('.session-card').length === 2);
  const changes = await page.evaluate(() => window.__CONTEXT_CALLS__.filter(c => c.cmd === 'set_session_archived').map(c => [c.args.sessionId, c.args.archived]));
  assert.deepEqual(changes, [['context-only', true], ['context-only', false]]);
  await page.locator('.session-card-open').filter({ hasText: 'First actual request' }).click();
  await page.locator('.detail-actions').getByRole('button', { name: '删除', exact: true }).click();
  const confirm = page.getByRole('dialog');
  await confirm.getByText('删除后无法恢复。').waitFor();
  await confirm.getByText('子会话也会一并删除。').waitFor();
  await confirm.getByRole('button', { name: '永久删除', exact: true }).waitFor();
  await confirm.getByRole('button', { name: '取消', exact: true }).click();
  assert.deepEqual(errors, []);
  console.log(`PASS: archive controls, badges and independent empty/archive filters fit the minimum window width (${engine})`);

  await page.evaluate(() => sessionStorage.setItem('codex-hierarchy', 'true'));
  await page.reload();
  const card = title => page.locator('.session-card').filter({ has: page.getByText(title, { exact: true }) });
  const expand = card('父任务').getByRole('button', { name: '展开 父任务 的 1 个子会话' });
  await expand.waitFor();
  assert.equal(await page.locator('.session-card').count(), 5);
  await page.locator('.sidebar-project-list .project-meta').getByText('8 个会话', { exact: true }).waitFor();
  await page.getByRole('combobox', { name: '当前 Agent' }).click();
  assert.equal(await page.getByRole('option', { name: 'Codex', exact: true }).getAttribute('aria-description'), '8 个会话');
  await page.keyboard.press('Escape');
  assert.equal(await card('孤儿任务').locator('.orphan-ribbon').textContent(), '孤儿');
  assert.equal(await card('独立执行').getByText('exec', { exact: true }).count(), 1);
  const relationBadges = row => row.locator('.session-card-path .session-fork-label');
  // 类型标签是卡片的一部分，点击它的实际位置应激活卡片或批量选择控件。
  async function clickBadge(row) {
    const badge = relationBadges(row);
    await badge.scrollIntoViewIfNeeded();
    const { x, y, width, height } = await badge.boundingBox();
    await page.mouse.click(x + width / 2, y + height / 2);
  }
  assert.equal(await relationBadges(card('父任务')).count(), 0);
  for (const [title, label] of [['侧聊样例', 'side chat'], ['普通分支样例', 'branch']]) {
    const row = card(title);
    assert.deepEqual(await relationBadges(row).allTextContents(), [label]);
    assert.equal(await relationBadges(row).locator('svg.ui-icon').count(), 1);
    assert.equal(await row.locator('.session-card-sub').getByText(label, { exact: true }).count(), 0);
    assert.equal(await row.locator('.session-card-open').getAttribute('aria-description'), label);
    assert.ok((await row.getAttribute('title')).includes('源会话 main'));
    const footer = row.locator('.session-card-path');
    assert.equal(await footer.locator('.session-project-path').count(), 1);
    assert.equal(await footer.locator('.session-children-toggle').count(), label === 'branch' ? 1 : 0);
    await clickBadge(row);
    const detailFork = page.locator('.fork-line');
    const collapse = detailFork.getByRole('button', { name: `${label}：收起共同历史`, exact: true });
    const expandHistory = detailFork.getByRole('button', { name: `${label}：展开共同历史（1 条消息）`, exact: true });
    assert.equal(await expandHistory.getAttribute('aria-expanded'), 'false');
    assert.equal(await expandHistory.locator('.fork-kind svg.ui-icon').count(), 1);
    assert.equal(await expandHistory.locator('.fork-divider').count(), 1);
    assert.equal(await page.locator('.detail-body').getByText('共同提问', { exact: true }).count(), 0);
    assert.deepEqual(await page.locator('.toc-list > li').allTextContents(), [`${label}展开`, '#01本会话自己的提问']);
    if (label === 'side chat') {
      const note = page.locator('.collapsible.context').filter({ hasText: 'side chat 边界说明' });
      await context.uncheck();
      await note.waitFor({ state: 'detached' });
      await context.check();
      const toggleNote = note.getByRole('button');
      assert.equal(await toggleNote.getAttribute('aria-expanded'), 'false');
      await toggleNote.click();
      assert.match(await note.locator('.code').textContent(), /^Side conversation boundary\./);
      assert.equal(await page.locator('.msg.user').filter({ hasText: 'Side conversation boundary.' }).count(), 0);
      assert.equal(await page.locator('.toc-title .status-tag').textContent(), '1 条提问');
      await context.uncheck();
      await note.waitFor({ state: 'detached' });
    }
    await expandHistory.click();
    assert.equal(await collapse.getAttribute('aria-expanded'), 'true');
    await page.locator('.detail-body').getByText('共同提问', { exact: true }).waitFor();
    await page.locator('.detail-header').getByRole('button', { name: '对话导览' }).click();
    const tocFork = page.locator('nav.toc .toc-fork').getByRole('button');
    assert.equal(await tocFork.getAttribute('aria-label'), `${label}：收起共同历史`);
    assert.equal(await tocFork.getAttribute('aria-expanded'), 'true');
    assert.equal(await tocFork.locator('.fork-kind svg.ui-icon').count(), 1);
    assert.equal(await tocFork.locator('.fork-divider').count(), 1);
    assert.equal(await tocFork.textContent(), `${label}收起`);
    await tocFork.click();
    await page.locator('.detail-body').getByText('共同提问', { exact: true }).waitFor({ state: 'detached' });
    await page.locator('.fork-line.flash').waitFor();
    assert.equal(await expandHistory.getAttribute('aria-expanded'), 'false');
    assert.equal(await tocFork.getAttribute('aria-expanded'), 'false');
    assert.equal(await tocFork.textContent(), `${label}展开`);
    await tocFork.click();
    await page.locator('.detail-body').getByText('共同提问', { exact: true }).waitFor();
    assert.equal(await collapse.getAttribute('aria-expanded'), 'true');
    assert.equal(await tocFork.getAttribute('aria-expanded'), 'true');
    assert.deepEqual(await page.locator('.toc-list > li').allTextContents(), ['共同提问', `${label}收起`, '#01本会话自己的提问']);
  }
  await clickBadge(card('侧聊样例'));
  await page.locator('.fork-line').getByRole('button', { name: 'side chat：展开共同历史（1 条消息）', exact: true }).waitFor();
  await context.check();
  assert.equal(await page.getByRole('button', { name: 'side chat 边界说明 共同历史到此结束' }).getAttribute('aria-expanded'), 'false');
  await context.uncheck();
  // 项目内隐藏路径时，侧聊只有类型标签，也需要保留这一行。
  await page.locator('.sidebar-project-list .project-item').first().click();
  const sideCard = card('侧聊样例');
  assert.deepEqual(await relationBadges(sideCard).allTextContents(), ['side chat']);
  assert.equal(await sideCard.locator('.session-project-path').count(), 0);
  await page.getByRole('button', { name: '批量管理', exact: true }).click();
  const selected = sideCard.getByRole('checkbox');
  assert.equal(await selected.getAttribute('aria-description'), 'side chat');
  await clickBadge(sideCard);
  assert.equal(await selected.isChecked(), true);
  await clickBadge(sideCard);
  assert.equal(await selected.isChecked(), false);
  await page.getByRole('button', { name: '完成', exact: true }).click();
  await page.locator('.sidebar-projects-header .project-item').click();
  await expand.click();
  await card('一级子任务').getByRole('button', { name: '展开 一级子任务 的 1 个子会话' }).click();
  await card('二级子任务').locator('.session-card-open').click();
  assert.equal(await relationBadges(card('二级子任务')).count(), 0);
  const header = page.locator('.detail-header');
  await header.getByRole('button', { name: '打开父会话 child' }).waitFor();
  const sessionId = header.getByRole('button', { name: '复制会话 ID：leaf' });
  const parentId = header.getByRole('button', { name: '复制父会话 ID：child' });
  await parentId.waitFor();
  assert.equal(await parentId.getAttribute('class'), await sessionId.getAttribute('class'));
  assert.equal(await parentId.locator('code').textContent(), 'child');
  assert.equal(await parentId.locator('.copy-id-icon').count(), 1);
  assert.equal(await header.getByRole('button', { name: '在终端恢复' }).count(), 0);
  assert.equal(await header.getByRole('button', { name: '归档', exact: true }).count(), 1);
  const forkLine = page.locator('.fork-line');
  await forkLine.getByRole('button', { name: '分叉点：展开共同历史（2 条消息）', exact: true }).waitFor();
  await page.getByText('子会话正文样例', { exact: true }).waitFor();
  assert.equal(await page.getByText('父会话的回答', { exact: true }).count(), 0);
  const task = page.locator('.msg.agent');
  assert.equal(await task.locator('.agent-head').textContent(), '任务leaf来自 /root/child正文已加密');
  const toc = page.locator('nav.toc');
  const questionCount = toc.locator('.toc-title .status-tag');
  assert.deepEqual(await toc.locator('.toc-list > li').allTextContents(), ['分叉点展开', '#01任务 leaf']);
  assert.equal(await questionCount.textContent(), '1 条提问');
  await forkLine.getByRole('button').click();
  await page.getByText('父会话的回答', { exact: true }).waitFor();
  assert.deepEqual(await toc.locator('.toc-list > li').allTextContents(), ['父会话的提问', '分叉点收起', '#01任务 leaf']);
  assert.equal(await questionCount.textContent(), '2 条提问');
  assert.equal(await questionCount.getAttribute('title'), '继承 1 条，本会话新增 1 条');
  await header.getByRole('button', { name: '对话导览' }).click();
  await toc.getByRole('button', { name: '继承的提问：父会话的提问' }).waitFor();
  await toc.getByRole('button', { name: '分叉点：收起共同历史', exact: true }).click();
  await page.locator('.fork-line.flash').waitFor();
  await page.getByText('父会话的回答', { exact: true }).waitFor({ state: 'detached' });
  assert.equal(await forkLine.getByRole('button').getAttribute('aria-expanded'), 'false');
  assert.equal(await questionCount.textContent(), '1 条提问');
  await page.keyboard.press('Escape');
  await card('父任务').getByRole('button', { name: '收起 父任务 的 1 个子会话' }).click();
  await header.getByRole('button', { name: '在列表定位' }).click();
  await card('二级子任务').locator('.session-card-open').waitFor();
  await card('父任务').hover();
  await card('父任务').getByRole('button', { name: '删除（父任务）' }).click();
  await page.getByRole('dialog').getByRole('button', { name: '永久删除', exact: true }).click();
  await page.locator('.placeholder').waitFor();
  await page.locator('.sidebar-project-list .project-meta').getByText('5 个会话', { exact: true }).waitFor();
  assert.equal(await page.locator('.session-card').count(), 4);
  assert.deepEqual(errors, []);
  console.log(`PASS: nested Codex sessions, fork line and outline, agent tasks, orphans, all-session counts, and cascade deletion (${engine})`);
} finally {
  await browser?.close();
  rmSync(dir, { recursive: true, force: true });
}
