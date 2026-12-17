import { chromium, webkit } from "playwright";
import assert from "node:assert/strict";
import { chooseAgent } from "../helpers/agent-switcher.mjs";
import { baseURL, engine } from "../helpers/browser.mjs";

const browser = engine === "webkit" ? await webkit.launch({ headless: true })
  : await chromium.launch({ channel: "chrome", headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    const main = "/Users/demo/work/main", other = "/Users/demo/work/other";
    const meta = (sessionId, projectDir, cwd, title = null) => ({
      sessionId, projectDir, cwd, title, model: null, firstTs: null, lastTs: null,
      realUserCount: Number(!!title), assistantTextCount: 0, assistantCount: 0, hasTranscript: true, sizeBytes: 132,
    });
    const mainShell = meta("abcd", "same-dir", main);
    const otherShell = { ...meta("dcba", "other-dir", other), hasTranscript: false };
    const keptShell = { ...meta("0123", "same-dir", main), hasTranscript: false };
    const rows = [mainShell, otherShell, meta("eeee", "same-dir", main, "保留正常会话"), meta("ffff", "other-dir", other, "另一个项目"), keptShell,
      meta("9999", "clean-dir", "/Users/demo/work/clean", "没有空会话的项目")];
    const catalog = sessions => {
      const projects = new Map();
      for (const { projectDir, cwd } of sessions) {
        const project = projects.get(projectDir) ?? { dirName: projectDir, displayPath: cwd, sessionCount: 0, lastActivity: null };
        project.sessionCount++;
        projects.set(projectDir, project);
      }
      return { sessions, warnings: [], projects: [...projects.values()] };
    };
    const view = (intl, cn) => ({ revision: 1, sources: { qoder: catalog(intl), "qoder-cn": catalog(cn) } });
    const candidate = (row, revision) => ({ sessionId: row.sessionId, projectDir: row.projectDir, revision,
      reason: row.hasTranscript ? "仅有初始化记录" : "没有对话日志，仅有状态目录", modifiedAt: "2026-11-24T03:00:00.000Z" });
    const calls = [];
    let callbacks = 0;
    let deletedIntl = false;
    window.cleanupCalls = calls;
    window.__TAURI_INTERNALS__ = { transformCallback: () => ++callbacks, invoke: async (command, args = {}) => {
      calls.push({ command, agent: args.agent, targets: args.targets });
      if (command === "list_agents") return [
        { id: "qoder", displayName: "Qoder", installed: true, deletePolicy: "trash", supportsEmptySessionCleanup: true },
        { id: "qoder-cn", displayName: "Qoder CN", installed: true, deletePolicy: "trash", supportsEmptySessionCleanup: true },
        { id: "claude", displayName: "Claude Code", installed: true, deletePolicy: "trash" },
        { id: "codex", displayName: "Codex", installed: true, deletePolicy: "permanent", supportsEmptySessionCleanup: true },
      ];
      if (command === "catalog") {
        if (args.agent === "claude") return catalog([rows[2]]);
        if (args.agent === "codex") return catalog(rows.filter(row => row.title || args.includeEmpty));
        return view(rows.filter(row => row.title || args.includeEmpty && !(deletedIntl && row === mainShell)),
          args.includeEmpty ? [mainShell] : []);
      }
      if (command === "preview_empty_sessions" && args.agent === "codex") return { grouped: false, warnings: [], sources: {
        codex: { catalog: catalog([mainShell, otherShell, keptShell]), targets: [candidate(mainShell, "codex-proof")] },
      } };
      if (command === "preview_empty_sessions") return { grouped: true, warnings: [], sources: {
        qoder: { catalog: catalog(deletedIntl ? [otherShell, keptShell] : [mainShell, { ...otherShell, title: "示例标题" }, keptShell]),
          targets: [...(deletedIntl ? [] : [candidate(mainShell, "intl-proof")]), candidate(otherShell, "other-proof")] },
        "qoder-cn": { catalog: catalog([mainShell]), targets: [candidate(mainShell, "cn-proof")] },
      } };
      if (command === "search_conversations") return { hits: [], skipped: 0, cancelled: false };
      if (command === "delete_empty_sessions") {
        if (args.agent === "qoder-cn") return { removed: [], failures: args.targets.map(session => ({ session, error: "会话已变化，已保留" })) };
        await new Promise(resolve => { window.finishCleanup = resolve; });
        deletedIntl = true;
        return { removed: args.targets, failures: [] };
      }
      if (command === "delete_sessions") throw Error("Empty cleanup fell back to ordinary deletion");
      return null;
    } };
  });
  await page.goto(baseURL);
  const clean = page.getByRole("button", { name: "清理空会话", exact: true });
  const batch = page.getByRole("button", { name: "批量管理", exact: true });
  await page.getByText("保留正常会话", { exact: true }).waitFor();
  assert.ok((await clean.boundingBox()).x < (await batch.boundingBox()).x);
  const showEmpty = page.getByRole("checkbox", { name: "空会话", exact: true });
  assert.equal(await showEmpty.isChecked(), false);

  await page.getByRole("searchbox").fill("保留");
  assert.equal(await clean.isDisabled(), true);
  assert.equal(await showEmpty.isVisible(), true);
  await page.getByRole("searchbox").fill("");
  await page.locator(".sidebar-project-list .project-item").filter({ hasText: "~/work/clean" }).click();
  await showEmpty.waitFor({ state: "detached" });
  assert.equal(await clean.isVisible(), true);
  await page.locator(".sidebar-project-list .project-item").filter({ hasText: "~/work/main" }).click();
  await showEmpty.waitFor();
  await clean.click();
  const preview = page.getByRole("dialog", { name: "清理空会话" });
  await preview.getByText("2 个空会话", { exact: true }).waitFor();
  await preview.getByText("Qoder · ~/work/main", { exact: true }).waitFor();
  assert.equal(await preview.getByRole("status").textContent(), "将所选 2 个空会话移入废纸篓。");
  const kept = preview.getByText("另有 1 个未列入清理。", { exact: true });
  assert.equal(await kept.isVisible(), false);
  await preview.getByText("查看名单（2 个）", { exact: true }).click();
  await kept.waitFor();
  assert.equal(await preview.getByRole("checkbox").count(), 2);
  const intl = preview.locator(".empty-cleanup-targets li").filter({ has: page.getByRole("checkbox", { name: /abcd（/ }) });
  assert.equal(await intl.locator("strong").textContent(), "无标题会话");
  assert.match(await intl.textContent(), /仅有初始化记录 · 132 B · 最后修改/);
  assert.equal(await intl.locator("time").getAttribute("datetime"), "2026-11-24T03:00:00.000Z");
  assert.equal(await intl.locator("code").textContent(), "abcd");
  assert.equal(await preview.getByText("保留正常会话", { exact: true }).count(), 0);
  await preview.getByRole("checkbox", { name: /abcd · CN/ }).uncheck();
  await preview.getByText("1 个空会话", { exact: true }).waitFor();
  assert.equal(await preview.getByRole("button", { name: "移入废纸篓", exact: true }).count(), 1);
  await preview.getByRole("button", { name: "取消", exact: true }).click();
  assert.equal(await page.evaluate(() => window.cleanupCalls.filter(call => call.command.startsWith("delete_")).length), 0);

  await page.getByRole("button", { name: /全部会话/ }).click();
  await clean.click();
  await preview.getByText("3 个空会话", { exact: true }).waitFor();
  await preview.getByText("查看名单（3 个）", { exact: true }).click();
  await preview.getByText("示例标题", { exact: true }).waitFor();
  await preview.getByText(/没有对话日志，仅有状态目录/).waitFor();
  await preview.getByRole("checkbox", { name: /dcba/ }).uncheck();
  await preview.getByRole("button", { name: "移入废纸篓", exact: true }).click();
  await page.getByRole("dialog", { name: "正在删除会话" }).getByRole("progressbar").waitFor();
  await page.waitForFunction(() => typeof window.finishCleanup === "function");
  await page.evaluate(() => window.finishCleanup());
  await page.getByText("1 个空会话已移入废纸篓，1 个空会话未清理", { exact: true }).waitFor();
  await page.getByText("会话已变化，已保留", { exact: true }).waitFor();
  const deletions = await page.evaluate(() => window.cleanupCalls.filter(call => call.command.startsWith("delete_")));
  assert.deepEqual(deletions.map(call => [call.command, call.agent, call.targets]).sort((a, b) => a[1].localeCompare(b[1])), [
    ["delete_empty_sessions", "qoder", [{ projectDir: "same-dir", sessionId: "abcd", revision: "intl-proof" }]],
    ["delete_empty_sessions", "qoder-cn", [{ projectDir: "same-dir", sessionId: "abcd", revision: "cn-proof" }]],
  ]);

  await chooseAgent(page, { label: "Codex" });
  await clean.click();
  await preview.getByText("Codex · 全部会话", { exact: true }).waitFor();
  const deletePermanently = preview.getByRole("button", { name: "永久删除", exact: true });
  await deletePermanently.waitFor();
  assert.equal(await preview.getByRole("status").textContent(), "将所选 1 个空会话永久删除。");
  const codexKept = preview.getByText("另有 2 个未列入清理。", { exact: true });
  assert.equal(await codexKept.isVisible(), false);
  await preview.getByText("查看名单（1 个）", { exact: true }).click();
  await codexKept.waitFor();
  await preview.getByRole("checkbox").uncheck();
  await preview.getByText("请选择要清理的会话。", { exact: true }).waitFor();
  assert.equal(await deletePermanently.isDisabled(), true);
  await preview.getByRole("button", { name: "取消", exact: true }).click();

  await page.locator(".sidebar-project-list .project-item").filter({ hasText: "~/work/other" }).click();
  await clean.click();
  await preview.getByText("没有可清理的空会话。", { exact: true }).waitFor();
  assert.equal(await deletePermanently.count(), 0);
  await preview.getByText("查看详情", { exact: true }).click();
  await preview.getByText("1 个未列入清理。", { exact: true }).waitFor();
  await preview.locator(".modal-actions").getByRole("button", { name: "关闭", exact: true }).click();

  await showEmpty.check();
  await chooseAgent(page, { label: "Claude Code" });
  await page.getByText("保留正常会话", { exact: true }).waitFor();
  assert.equal(await clean.count(), 0);
  assert.equal(await showEmpty.isChecked(), true);
  await showEmpty.click();
  await showEmpty.waitFor({ state: "detached" });
  assert.deepEqual(errors, []);
  console.log(`PASS: Qoder and Codex empty-session cleanup confirmation, details, scoped selection and conditional filter (${engine})`);
} finally {
  await browser.close();
}
