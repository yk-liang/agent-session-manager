import test from 'node:test';
import assert from 'node:assert/strict';
import { sessionForkLabel, sessionForkParentId } from '../../src/utils.ts';

const base = {
  sessionId: 's1',
  projectDir: '-tmp-demo',
  cwd: '/tmp/demo',
  title: 'demo',
  model: null,
  version: null,
  gitBranch: null,
  entrypoint: null,
  firstTs: null,
  lastTs: null,
  userCount: 1,
  assistantCount: 1,
  realUserCount: 1,
  assistantTextCount: 1,
  hasTranscript: true,
};

test('sessionForkLabel resolves unified fork metadata across agents and keeps subagents separate', () => {
  assert.equal(sessionForkLabel({ ...base, fork: { kind: 'sideQuestion', parentId: 'p1' } }), 'side question');
  assert.equal(sessionForkLabel({ ...base, fork: { kind: 'sideChat', parentId: 'p1' } }), 'side chat');
  assert.equal(sessionForkLabel({ ...base, fork: { kind: 'branch', parentId: 'p1' } }), 'branch');
  assert.equal(sessionForkParentId({ ...base, fork: { kind: 'sideQuestion', parentId: 'p1' } }), 'p1');

  // 兼容旧 Codex fixture（仅写 codex 字段）。
  assert.equal(sessionForkLabel({ ...base, codex: { canResume: true, sideChat: true, forkedFromId: 'p2' } }), 'side chat');
  assert.equal(sessionForkLabel({ ...base, codex: { canResume: true, forkedFromId: 'p2' } }), 'branch');
  assert.equal(sessionForkParentId({ ...base, codex: { canResume: true, forkedFromId: 'p2' } }), 'p2');

  // 子智能体由会话树表示，不叠加 fork 标签。
  assert.equal(
    sessionForkLabel({
      ...base,
      fork: { kind: 'branch', parentId: 'p1' },
      subagent: { parentId: 'p1', orphan: false },
    }),
    undefined,
  );
});
