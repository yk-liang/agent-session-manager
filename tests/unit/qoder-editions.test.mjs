import assert from "node:assert/strict";
import test from "node:test";
import { mergeSourceCatalogs, sessionAgents, sessionsBySource } from "../../src/sessionSources.ts";
import { catalogGroups } from "../../src/sessionGroups.ts";
import { sessionKey } from "../../src/utils.ts";
import { findRequestSession } from "../../src/usage/requestSession.ts";

const shared = { projectDir: "same-project", sessionId: "same-id" };
function edition(title, path, lastTs) {
  const parent = { ...shared, title, cwd: path, lastTs, hasTranscript: true };
  const child = { ...parent, sessionId: "subagent:same-id:worker", subagent: {
    id: "worker", parent: shared, projectOwner: { ...shared, cwd: path }, orphan: false,
  } };
  return { sessions: [parent, child], projects: [{ dirName: shared.projectDir, displayPath: path, sessionCount: 2, lastActivity: lastTs }], warnings: [] };
}
const international = edition("International", "/repo", "2026-11-24T10:00:00Z");
const cn = edition("CN", "/repo", "2026-11-25T10:00:00Z");
const empty = { projects: [], sessions: [], warnings: [] };
const merged = (first, second) => mergeSourceCatalogs({ revision: 7, sources: { qoder: first, "qoder-cn": second } });

test("the Qoder entry owns both editions without changing single-edition badge visibility", () => {
  const intlAgent = { id: "qoder", displayName: "Qoder" };
  const cnAgent = { id: "qoder-cn", displayName: "Qoder CN" };
  assert.deepEqual(sessionAgents([intlAgent, cnAgent]), [intlAgent]);
  assert.deepEqual(sessionAgents([cnAgent]), [intlAgent]);
  for (const catalog of [merged(international, empty), merged(empty, cn)]) {
    assert.equal(catalogGroups(catalog).mixedQoder, false);
    assert.equal(catalogGroups(catalog).groups[0].dirName, "group:root:/repo");
  }
});

test("identical session and child IDs retain their edition for trees, batch actions and request navigation", () => {
  const catalog = merged(international, cn);
  const { groups, mixedQoder, tree } = catalogGroups(catalog);
  assert.equal(mixedQoder, true);
  assert.equal(groups.length, 1);
  assert.equal(groups[0].sessionCount, 4);
  assert.deepEqual(catalog.sessions.map(row => row.title), ["CN", "CN", "International", "International"]);
  assert.equal(new Set(catalog.sessions.map(sessionKey)).size, 4);
  for (const [agent, rows] of sessionsBySource("qoder", catalog.sessions)) {
    const [parent, child] = rows;
    assert.equal(tree.parent(child), parent);
    assert.equal(sessionKey(child.subagent.projectOwner), sessionKey(parent));
    assert.equal(findRequestSession(catalog, { agent, session: shared.sessionId, request: {} }), parent);
  }
  const otherPath = edition("CN", "/other-repo", cn.sessions[0].lastTs);
  assert.equal(catalogGroups(merged(international, otherPath)).groups.length, 2);
});
