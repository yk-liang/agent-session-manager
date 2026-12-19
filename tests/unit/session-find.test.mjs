import test from 'node:test';
import assert from 'node:assert/strict';
import { sessionRows } from '../../src/sessionContent.ts';
import { findSessionMatches, initialMatch, restoreSelection, matchAt, fragmentHighlights } from '../../src/sessionFind.ts';

test('find counts only own dialogue, retaining each occurrence and the original block key', () => {
  const rows = sessionRows([
    { type: 'user', message: { content: 'go' } },
    { type: 'context', message: { content: 'go' } },
    { type: 'user', isMeta: true, message: { content: 'go' } },
    { type: 'assistant', message: { content: [
      { type: 'thinking', thinking: 'go' },
      { type: 'text', text: '  😀GoGO ' },
      { type: 'tool_result', content: 'go' },
      { type: 'file', filename: 'go' },
      { type: 'text', text: 'go' },
    ] } },
    { type: 'agent', uuid: 'later', message: { content: 'Next go' } },
    { type: 'user', message: { content: 'go'.repeat(205) } },
  ], 1);
  const content = { rows, inherited: 1 };
  const results = findSessionMatches(content, 'go');
  assert.equal(results.total, 209);
  assert.deepEqual([0,1,2].map(i => {
    const {blockKey, start, end} = matchAt(results, i);
    return [blockKey, start, end];
  }), [['3.1', 2, 4], ['3.1', 4, 6], ['3.4', 0, 2]]);
  assert.equal(matchAt(results, -1).start, 408);
  assert.equal(matchAt(results, 209).index, 0);
  assert.equal(initialMatch(results, content, {eventId: 'later', eventIndex: 2, snippet: 'go'}).index, 3);
  assert.equal(initialMatch(results, content, {eventId: null, eventIndex: 0, snippet: '…Next go'}).index, 3);
});

test('refresh preserves the first and later selections and falls back to a neighbor on deletion', () => {
  const message = uuid => ({type:'user', uuid, message:{content:'one one'}});
  const find = (...ids) => findSessionMatches({rows:sessionRows(ids.map(message)), inherited:0}, 'one');
  const before = find('a','b');
  const refreshed = find('z','a','b');
  assert.equal(restoreSelection(refreshed, matchAt(before, 0)).index, 2);
  assert.equal(restoreSelection(refreshed, matchAt(before, 3)).index, 5);
  assert.equal(restoreSelection(find('a'), matchAt(before, 3)).index, 1);
  assert.equal(restoreSelection(find('b'), matchAt(before, 0)).uuid, 'b');
  assert.equal(restoreSelection(find(), matchAt(before, 0)), undefined);
});

test('a million dense hits keep exact offsets and render only the selected window', () => {
  const rows = sessionRows([{type:'assistant',message:{content:'a'.repeat(1_000_000)}}]);
  const results = findSessionMatches({rows, inherited:0}, 'a');
  assert.equal(results.total, 1_000_000);
  const last = matchAt(results, -1);
  assert.equal(last.start, 999_999);
  const highlights = fragmentHighlights(results.byBlock.get(last.blockKey), 999_000, 1_000_000, {...last});
  assert.equal(highlights.length, 200);
  assert.deepEqual(highlights.at(-1), {start:1000, end:1001, active:true});
});

test('messages without IDs can move if their timestamp and role identify one match', () => {
  const message = (timestamp, type = 'assistant') => ({type,timestamp,message:{content:'same'}});
  const find = (...events) => findSessionMatches({rows:sessionRows(events), inherited:0}, 'same');
  const t = '2026-09-03T01:00:01Z';
  const other = message('2026-09-03T01:00:00Z');
  const original = message(t);
  const first = matchAt(find(original), 0);
  assert.equal(restoreSelection(find(other, original), first).index, 1);
  assert.equal(restoreSelection(find(message(t,'user'), original), first).index, 1);
  assert.equal(restoreSelection(find(other, original, message(t)), first).index, 0);
  assert.equal(restoreSelection(find(other, message(undefined)), matchAt(find(message(undefined)), 0)).index, 0);
});
