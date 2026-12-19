import test from 'node:test';
import assert from 'node:assert/strict';
import { DEFAULT_VISIBILITY, sessionRows, rowVisible, toolDescription, visibleSessionRows } from '../../src/sessionContent.ts';
import { activityItems, commandOutcome, itemStatus, resultStatus, skipped } from '../../src/activity.ts';
import { findSessionMatches } from '../../src/sessionFind.ts';
import { matchRanges } from '../../src/conversationText.ts';

test('only normalized dialogue is searched; literal instruction markup is preserved', () => {
  const quote = '<system-reminder>quoted instructions</system-reminder>';
  const event = { type: 'assistant', message: { content: [null, { type: 'text', text: 12 }, { type: 'thinking', thinking: 'hidden' }, { type: 'tool_result', content: 'hidden' }, { type: 'text', text: quote }] } };
  const file = {type:'user',message:{content:[{type:'file',filename:'attachment.png'}]}};
  const rows = sessionRows([
    event, file, {type:'user',isMeta:true,message:{content:'hidden'}},
    {type:'context',message:{role:'user',content:'hidden runtime context'}},
    {type:'context',message:{role:'developer',content:'hidden runtime context'}},
  ]);
  const count = query => findSessionMatches({rows, inherited: 0}, query).total;
  assert.equal(count(quote), 1);
  assert.equal(count('quoted instructions'), 1);
  assert.equal(count('hidden'), 0);
  assert.equal(count('runtime'), 0);
  assert.equal(count('attachment.png'), 0);
  assert.equal(rowVisible(sessionRows([file])[0], { tool: false, thinking: false, context: false }), true);
});

test('literal matching keeps Unicode and original case ranges intact', () => {
  const text = '😀中İABc [x].*';
  assert.deepEqual(matchRanges(text, 'i'), [[3,4]]);
  assert.deepEqual(matchRanges(text, 'i\u0307'), [[3,4]]);
  assert.deepEqual(matchRanges(text, 'aBc'), [[4,7]]);
  assert.deepEqual(matchRanges(text, '😀'), [[0,2]]);
  assert.deepEqual(matchRanges(text, '[x].*'), [[8,13]]);
  assert.deepEqual(matchRanges(text, '  '), []);
  assert.deepEqual(matchRanges('测试测试', '测试'), [[0,2], [2,4]]);
  assert.deepEqual(matchRanges('İİ', 'i'), [[0,1], [1,2]]);
  assert.deepEqual(matchRanges('ΟΣ', 'σ'), [[1,2]]);
  assert.equal(matchRanges('a '.repeat(1000), 'a').length, 200);
  assert.equal(matchRanges('a'.repeat(205), 'a', Infinity).length, 205);
});


test('tool results pair in source order and unmatched results stay visible', () => {
  const call = { type: 'tool_use', id: 'reused', name: 'Bash' };
  const result = content => ({ type: 'tool_result', tool_use_id: 'reused', content });
  const assistant = (...content) => ({ type: 'assistant', message: { content } });
  const user = (...content) => ({ type: 'user', message: { content } });
  const rows = sessionRows([
    user(result('older orphan')),
    assistant(call, result('server-side')),
    assistant(call),
    user(result('later client result'), result('extra orphan')),
  ]);
  assert.equal(rows[1].blocks[0].result.content, 'server-side');
  assert.equal(rows[2].blocks[0].result.content, 'later client result');
  assert.equal(rows[0].blocks[0].linked, undefined);
  assert.equal(rows[3].blocks[1].linked, undefined);
  assert.equal(rows[3].blocks[0].linked, true);
  const forked = sessionRows([assistant(call), user(result('child result'))], 1);
  assert.equal(forked[0].blocks[0].result, undefined);
  assert.equal(forked[1].blocks[0].linked, undefined);

  assert.equal(toolDescription({ type: 'tool_use', input: { toolSummary: 'List\n  files' } }), 'List files');
  assert.equal(toolDescription({ type: 'tool_use', input: { Description: 'Subagent task' } }), 'Subagent task');
});

test('activity rows merge across events and adjacent browsing collapses into one group', () => {
  const read = (id, path) => ({ type: 'assistant', message: { content: [{ type: 'tool_use', id, name: 'Read', ops: [{ kind: 'read', path }] }] } });
  const sed = { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'b', name: 'Bash',
    ops: [{ kind: 'shell', intent: 'read', exit_code: 0, steps: [{ kind: 'read', path: '/p/b.ts' }] }] }] } };
  const rows = sessionRows([
    { type: 'user', message: { content: '看看这两个文件' } },
    { type: 'assistant', message: { content: [{ type: 'text', text: '先读一下' }, { type: 'thinking', thinking: '计划' }] } },
    read('a', '/p/a.ts'),
    { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'a', content: 'x' }] } },
    sed,
    { type: 'assistant', message: { content: [{ type: 'tool_use', id: 'c', name: 'apply_patch', ops: [{ kind: 'edit', path: '/p/a.ts', added: 1, removed: 0 }, { kind: 'search', pattern: 'x' }] }] } },
    { type: 'assistant', message: { content: [{ type: 'text', text: '改好了' }] } },
  ]);
  assert.deepEqual(visibleSessionRows(rows, DEFAULT_VISIBILITY), [
    { index: 0, members: [] }, { index: 1, members: [2, 4, 5] }, { index: 6, members: [] },
  ]);
  const parts = [1, 2, 4, 5].flatMap(i => rows[i].blocks).filter(part => part.content.type !== 'text');
  assert.deepEqual(activityItems(parts).map(item => item.type === 'browse' ? item.items.map(i => i.key) : item.type),
    ['thinking', ['2.0', '4.0'], 'tool', 'tool']);
});

test('confirmed scripts join only the adjacent native call and stay attached to it', () => {
  const script = { type: 'tool_use', id: 'script', name: 'exec', execution: 'native', ops: [{ kind: 'exec', calls: [], lines: 1 }] };
  const native = { type: 'tool_use', id: 'native', name: 'exec_command', status: 'completed', ops: [{ kind: 'shell', intent: 'git_diff', head: 'git diff' }] };
  const thinking = { type: 'thinking', thinking: '计划' };
  const cards = content => {
    const [row, results] = sessionRows([
      { type: 'assistant', message: { content } },
      { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 'script', content: 'Script completed' }] } },
    ]);
    assert.equal(results.blocks[0].linked, true);
    return activityItems(row.blocks).flatMap(entry => entry.type === 'tool'
      ? [[entry.item.part.content.id, entry.item.script?.content.id, entry.item.script?.result.content]] : []);
  };
  assert.deepEqual(cards([script, native]), [['native', 'script', 'Script completed']]);
  const long = [...Array(40).fill(thinking), script, native].map(block => ({ type: 'assistant', message: { content: [block] } }));
  assert.deepEqual(visibleSessionRows(sessionRows(long), DEFAULT_VISIBILITY).at(-1), { index: 40, members: [41] });
  for (const content of [[script, thinking, native], [script, { ...native, id: 'other' }, native], [native, script], [{ ...script, execution: undefined }, native]]) {
    assert.deepEqual(cards(content).map(([, attached]) => attached), content.filter(block => block.type === 'tool_use').map(() => undefined));
  }
});

test('only consecutive polls of one background session collapse', () => {
  const input = (session, action = 'poll') => ({ kind: 'terminal_input', session, action });
  const exec = (op, extra) => ({ kind: 'exec', lines: 1, lead: [0, 0], calls: [{ tool: 'write_stdin', ops: [op] }], ...extra });
  const part = (op, i, result = { type: "tool_result" }) => ({ key: `${i}`, content: { type: 'tool_use', ops: [op] }, result });
  const groups = (...ops) => activityItems(ops.map((op, i) => Array.isArray(op) ? part(op[0], i, op[1]) : part(op, i)))
    .map(entry => entry.type === 'tool' ? entry.item.key : entry.items.map(item => item.key));
  assert.deepEqual(groups(exec(input(7)), input(7), exec(input(7)), exec(input(8)), input(8)), [['0', '1', '2'], ['3', '4']]);
  const failed = [exec(input(7)), { type: 'tool_result', is_error: true, content: 'Script failed' }];
  const denied = [exec(input(7)), { type: 'tool_result', is_error: true, content: 'hook denied' }];
  for (const other of [failed, denied, [exec(input(7)), { status: 'running' }], input(7, 'send'), exec(input(7, 'interrupt')), { kind: 'wait' },
    exec(input(7), { state: { calls: ['rt'] } }), exec(input(7), { features: ['conditional'] })]) {
    assert.deepEqual(groups(input(7), input(7), other, input(7)), [['0', '1'], '2', '3']);
  }
  assert.deepEqual(groups({ kind: 'read', path: 'a' }, { kind: 'read', path: 'b' }, input(7), input(7)), [['0', '1'], ['2', '3']]);
});

test('tool status resolves denied, cancelled, exit-one outcomes and multi-block errors consistently', () => {
  const item = (result, op) => ({ key: 't', index: 0, op, part: { key: 't', content: { type: 'tool_use' }, result } });
  assert.equal(itemStatus(item({ type: 'tool_result', status: 'cancelled', content: 'details' })), 'cancelled');
  assert.equal(itemStatus(item({ type: 'tool_result', is_error: true, content: 'Command aborted' })), 'cancelled');
  assert.equal(itemStatus(item({ type: 'tool_result', is_error: true, content: '<tool_use_error>Blocked: sleep 120</tool_use_error>' })), 'denied');
  assert.equal(skipped({ type: 'tool_result', is_error: true, error_summary: 'Command aborted', content: 'Command aborted\n\nactual output' }), undefined);
  assert.equal(skipped({ type: 'tool_result', is_error: true, content: [{ type: 'text', text: 'Command cancelled' }, { type: 'text', text: 'extra diagnostic' }] }), undefined);
  assert.equal(skipped({ type: 'tool_result', is_error: true, content: 'Build aborted\ncompiler error' }), undefined);
  assert.equal(skipped({ type: 'tool_result', is_error: true, content: 'Blocked: database locked' }), undefined);
  assert.equal(resultStatus({ type: 'tool_result', status: 'error', content: 'failed' }), 'error');
  const silentDiff = item(
    { type: 'tool_result', is_error: true, exit_code: 1, command_output_kind: 'empty' },
    { kind: 'shell', intent: 'diff', exit_one: 'silent_differences' },
  );
  assert.equal(commandOutcome(silentDiff), 'differences');
  assert.equal(itemStatus(silentDiff), 'completed');
});
