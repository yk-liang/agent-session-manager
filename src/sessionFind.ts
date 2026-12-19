import { matchOffsets, MAX_HIGHLIGHTS, type Highlight } from "./conversationText.ts";
import type { SessionRow } from "./sessionContent.ts";
import type { ConversationSearchTarget } from "./types";

export type FindContent = { rows: SessionRow[]; inherited: number };

interface Location {
  eventIndex: number;
  uuid?: string;
  /** 部分 Codex 消息没有 UUID。时间戳和角色只用于刷新后辅助定位。 */
  timeRole?: string;
  blockIndex: number;
  blockKey: string;
}

export interface BlockMatches extends Location {
  /** 本块第一处匹配在会话中的序号，从 0 开始。 */
  first: number;
  /** 相对于气泡中 trim 后文本的 UTF-16 左闭右开区间。 */
  offsets: Uint32Array;
}

export interface SessionMatch extends Location {
  index: number;
  start: number;
  end: number;
}

interface Results {
  total: number;
  blocks: BlockMatches[];
  byBlock: Map<string, BlockMatches>;
}

/** sessionRows 只为对话消息创建文本块。和列表搜索一样跳过共同历史，不跨块匹配。 */
export function findSessionMatches({ rows, inherited }: FindContent, query: string): Results {
  const result: Results = { total: 0, blocks: [], byBlock: new Map() };
  if (!query.trim()) return result;
  for (let eventIndex = inherited; eventIndex < rows.length; eventIndex++) {
    const { event, blocks } = rows[eventIndex];
    for (const [blockIndex, { key, content }] of blocks.entries()) {
      if (content.type !== "text" || !content.text) continue;
      const offsets = matchOffsets(content.text.trim(), query);
      if (!offsets.length) continue;
      const timeRole = !event.uuid && event.timestamp ? `${event.timestamp}:${event.type}` : undefined;
      const block = { eventIndex, uuid: event.uuid, timeRole, blockIndex, blockKey: key, first: result.total, offsets };
      result.blocks.push(block);
      result.byBlock.set(key, block);
      result.total += offsets.length / 2;
    }
  }
  return result;
}

/** 只展开当前一处的位置，正反向越界时首尾循环。 */
export function matchAt({ total, blocks }: Results, index: number): SessionMatch | undefined {
  if (!total) return;
  index = (index % total + total) % total;
  let low = 0, high = blocks.length;
  while (low + 1 < high) {
    const mid = (low + high) >>> 1;
    if (blocks[mid].first <= index) low = mid;
    else high = mid;
  }
  const { first, offsets, ...location } = blocks[low];
  const i = (index - first) * 2;
  return { ...location, index, start: offsets[i], end: offsets[i + 1] };
}

/** 找到本块中第一处起点不早于 start 的匹配，返回块内序号。 */
function lowerBound(offsets: Uint32Array, start: number) {
  let low = 0, high = offsets.length / 2;
  while (low < high) {
    const mid = (low + high) >>> 1;
    if (offsets[mid * 2] < start) low = mid + 1;
    else high = mid;
  }
  return low;
}

export function fragmentHighlights(block: BlockMatches, start: number, end: number, current?: SessionMatch) {
  const { first, offsets } = block;
  const count = offsets.length / 2;
  const centered = current ? current.index - first - Math.floor(MAX_HIGHLIGHTS / 2) : 0;
  const from = Math.max(lowerBound(offsets, start), Math.min(count - MAX_HIGHLIGHTS, centered));
  // 被截断的前文在展示片段中占一个省略号。
  const origin = start > 0 ? start - 1 : 0;
  const highlights: Highlight[] = [];
  for (let i = from; i < count && highlights.length < MAX_HIGHLIGHTS; i++) {
    if (offsets[i * 2 + 1] > end) break;
    highlights.push({ start: offsets[i * 2] - origin, end: offsets[i * 2 + 1] - origin, active: first + i === current?.index });
  }
  return highlights;
}

/** 从列表进入时消息可能已经移位，优先用 UUID，其次用原位置和摘要恢复。 */
export function initialMatch(result: Results, { rows, inherited }: FindContent, target: ConversationSearchTarget) {
  const anchor = target.snippet.replace(/^…|…$/g, "");
  const byId = target.eventId && result.blocks.find(block => block.uuid === target.eventId);
  if (byId) return matchAt(result, byId.first);
  let bySnippet: BlockMatches | undefined;
  for (const block of result.blocks) {
    const { eventIndex, blockIndex } = block;
    if (!rows[eventIndex].blocks[blockIndex].content.text?.includes(anchor)) continue;
    if (eventIndex === target.eventIndex + inherited) return matchAt(result, block.first);
    bySnippet ??= block;
  }
  return matchAt(result, bySnippet?.first ?? 0);
}

/** 刷新时按消息和块内位置恢复。原匹配删除时选原序号的后一项，末项删除时退到前一项。 */
export function restoreSelection(result: Results, previous: SessionMatch) {
  // 只追加内容时块位置不变，也避免重复 UUID 把选中项带到更早的消息上。
  let block = result.byBlock.get(previous.blockKey);
  if (previous.uuid && block?.uuid !== previous.uuid) {
    block = result.blocks.find(item => item.uuid === previous.uuid && item.blockIndex === previous.blockIndex);
  } else if (previous.timeRole && block?.timeRole !== previous.timeRole) {
    // 同一时刻可能有多个同角色消息。只在唯一匹配时跨行恢复，否则沿用原序号。
    const candidates = result.blocks.filter(item => item.timeRole === previous.timeRole && item.blockIndex === previous.blockIndex);
    block = candidates.length === 1 ? candidates[0] : undefined;
  }
  if (block) {
    const i = lowerBound(block.offsets, previous.start);
    if (block.offsets[i * 2] === previous.start) return matchAt(result, block.first + i);
  }
  return matchAt(result, Math.min(previous.index, result.total - 1));
}
