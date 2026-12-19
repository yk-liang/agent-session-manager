export type Highlight = { start: number; end: number; active?: boolean };

/** 单个文本片段的渲染预算，查找计数不受此限制。 */
export const MAX_HIGHLIGHTS = 200;
const EMPTY = new Uint32Array();

function foldCase(text: string): string {
  // 与后端逐字符小写一致，避免整串转换时词尾的 Σ 变成 ς。
  return text.replace(/Σ/g, "σ").toLowerCase();
}

/** 按原文 UTF-16 起止位置成对存储，避免高频字符产生大量临时数组和匹配对象。 */
export function matchOffsets(text: string, query: string, limit = Infinity): Uint32Array {
  const needle = foldCase(query.trim());
  if (!needle || limit <= 0) return EMPTY;
  const folded = foldCase(text);
  let start = folded.indexOf(needle);
  if (start < 0) return EMPTY;
  let offsets = new Uint32Array(8);
  let length = 0;
  while (start >= 0 && length < limit * 2) {
    if (length === offsets.length) {
      const larger = new Uint32Array(length * 2);
      larger.set(offsets);
      offsets = larger;
    }
    offsets[length++] = start;
    offsets[length++] = start + needle.length;
    start = folded.indexOf(needle, start + needle.length);
  }
  const result = offsets.subarray(0, length);
  if (folded.length !== text.length) restoreSourceOffsets(text, result);
  return result;
}

// 小写转换可能把一个字符扩展成多个字符。起点向前、终点向后对齐原字符边界。
function restoreSourceOffsets(text: string, offsets: Uint32Array) {
  let folded = 0, source = 0, index = 0;
  for (const char of text) {
    folded += char.toLowerCase().length;
    if (index % 2 === 0 && offsets[index] < folded) offsets[index++] = source;
    source += char.length;
    if (index % 2 === 1 && offsets[index] <= folded) offsets[index++] = source;
    if (index === offsets.length) break;
  }
}

/** 列表摘要只为实际展示的命中构造区间。 */
export function matchRanges(text: string, query: string, limit = MAX_HIGHLIGHTS): [number, number][] {
  const offsets = matchOffsets(text, query, limit);
  const ranges: [number, number][] = [];
  for (let i = 0; i < offsets.length; i += 2) ranges.push([offsets[i], offsets[i + 1]]);
  return ranges;
}
