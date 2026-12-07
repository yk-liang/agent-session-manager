import assert from "node:assert/strict";
import { chromium, webkit } from "playwright";
import { baseURL, engine } from "../helpers/browser.mjs";

const browser = engine === "webkit" ? await webkit.launch({ headless: true })
  : await chromium.launch({ channel: "chrome", headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.addInitScript(() => {
    const agent = "antigravity";
    const session = (id, title, canDelete) => ({
      sessionId: id, projectDir: `project-${id}`, title, cwd: `/tmp/fixture/${id}`, canDelete,
      entrypoint: canDelete ? "cli" : "antigravity", hasTranscript: true, realUserCount: 1, assistantTextCount: 1,
    });
    let sessions = [session("one", "CLI 会话甲", true), session("two", "CLI 会话乙", true),
      session("desktop", "桌面会话", false)];
    const deletions = window.__ANTIGRAVITY_DELETIONS__ = [];
    let callbackId = 0;
    window.__TAURI_INTERNALS__ = {
      transformCallback: () => ++callbackId,
      invoke: async (command, args) => {
        if (command === "list_agents") return [{ id: agent, displayName: "Antigravity", installed: true,
          supportsResume: false, deletePolicy: location.search ? "readOnly" : "permanent" }];
        if (command === "catalog") return { sessions, projects: sessions.map(s => ({
          dirName: s.projectDir, displayPath: s.cwd, sessionCount: 1, lastActivity: null,
        })), warnings: [] };
        if (command === "read_session") return {
          meta: sessions.find(s => s.sessionId === args.sessionId && s.projectDir === args.projectDir),
          events: [{ type: "user", uuid: "prompt", message: { content: "会话内容" } }],
        };
        if (command === "delete_sessions") {
          deletions.push({ agent: args.agent, sessions: args.sessions });
          sessions = sessions.filter(s => !args.sessions.some(target => target.sessionId === s.sessionId));
          return { removed: args.sessions, failures: [] };
        }
        throw Error(`Unexpected command: ${command}`);
      },
    };
  });
  const card = title => page.locator(".session-card").filter({ hasText: title });
  const deleteDetail = page.getByRole("button", { name: "删除", exact: true });
  const batch = page.getByRole("button", { name: "批量管理", exact: true });
  const dialog = page.getByRole("dialog");
  const deletions = () => page.evaluate(() => window.__ANTIGRAVITY_DELETIONS__);

  await page.goto(baseURL);
  await card("CLI 会话甲").locator(".session-card-open").click();
  await deleteDetail.click();
  await dialog.getByText("删除后无法恢复。", { exact: true }).waitFor();
  assert.equal(await dialog.getByRole("button", { name: "永久删除", exact: true }).count(), 1);
  await dialog.getByRole("button", { name: "取消", exact: true }).click();
  assert.deepEqual(await deletions(), []);

  await card("桌面会话").locator(".session-card-open").click();
  await page.locator(".content-pane").getByText("桌面会话", { exact: true }).waitFor();
  assert.equal(await deleteDetail.count(), 0);
  await batch.click();
  assert.equal(await card("桌面会话").getByRole("checkbox").isDisabled(), true);
  await page.getByRole("button", { name: "全选结果", exact: true }).click();
  await page.locator(".batch-status").getByText("已选中 2 个会话").waitFor();
  await page.getByRole("button", { name: "删除所选", exact: true }).click();
  assert.equal(await dialog.getByText("桌面会话", { exact: true }).count(), 0);
  await dialog.getByRole("button", { name: "永久删除（2 项）", exact: true }).click();
  await card("CLI 会话甲").waitFor({ state: "detached" });
  await card("CLI 会话乙").waitFor({ state: "detached" });
  assert.equal(await card("桌面会话").count(), 1);
  const requests = await deletions();
  assert.equal(requests.length, 1);
  assert.equal(requests[0].agent, "antigravity");
  assert.deepEqual(requests[0].sessions.sort((a, b) => a.sessionId.localeCompare(b.sessionId)),
    [{ sessionId: "one", projectDir: "project-one" }, { sessionId: "two", projectDir: "project-two" }]);

  await page.goto(new URL("?no-agy", baseURL).href);
  await card("CLI 会话甲").locator(".session-card-open").click();
  await page.locator(".content-pane").getByText("CLI 会话甲", { exact: true }).waitFor();
  assert.equal(await deleteDetail.count(), 0);
  assert.equal(await batch.count(), 0);
  assert.deepEqual(errors, []);
  console.log(`PASS: Antigravity confirms permanent deletion and only submits CLI-managed sessions (${engine})`);
} finally {
  await browser.close();
}
