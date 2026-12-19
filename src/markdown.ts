import { unified } from "unified";
import remarkParse from "remark-parse";
import remarkGfm from "remark-gfm";
import type { Highlight } from "./conversationText.ts";

type MarkdownNode = { type: string; value?: string; position?: { start: { offset?: number } }; children?: MarkdownNode[] };
type HtmlNode = {
  type: string;
  value?: string;
  tagName?: string;
  properties?: Record<string, unknown>;
  position?: { start: { offset: number }; end: { offset: number } };
  children?: HtmlNode[];
};
const parser = unified().use(remarkParse).use(remarkGfm);
const formatting = new Set(["heading", "list", "blockquote", "code", "inlineCode", "emphasis", "strong", "delete", "link", "image", "table", "thematicBreak", "break", "footnoteReference"]);

/** 用真实语法树识别 Markdown；纯段落与日志不改变空白、换行或标签文字。只处理当前可见片段。 */
export function canRenderMarkdown(text: string): boolean {
  const start = text.trimStart();
  // 原始 JSON/JSON 片段中的星号、下划线属于数据，不按行内 Markdown 处理。
  if (start.startsWith("{") || /^\[\s*["{\[]/.test(start)) return false;
  if (!/[#*_`~\[\]<>|\\\-+=.!:]|(?:^|\n) {4}/.test(text)) return false;
  const root = parser.parse(text) as MarkdownNode;
  let formatted = false;
  const visit = (node: MarkdownNode) => {
    const offset = node.position?.start.offset;
    // 普通消息中的裸 URL/邮箱不单独触发格式转换；显式链接和已有 Markdown 中的链接仍正常渲染。
    const explicitLink = node.type !== "link" || (offset !== undefined && (text[offset] === "[" || text[offset] === "<"));
    if (formatting.has(node.type) && explicitLink) formatted = true;
    node.children?.forEach(visit);
  };
  visit(root);
  return formatted;
}

/** 普通文本直接对应源码，行内代码带反引号，围栏代码的范围还包括语言名。映射不确定时保留原文。 */
function sourceOffset(source: string, child: HtmlNode, parent: HtmlNode) {
  const code = parent.tagName === "code";
  const position = child.position ?? (code && parent.position);
  if (!position || !child.value) return;
  const offset = position.start.offset;
  const raw = source.slice(offset, position.end.offset);
  if (child.value === raw) return offset;
  if (!code) return;
  const from = /^ {0,3}(?:`{3,}|~{3,})[^\n]*\n/.exec(raw)?.[0].length ?? 0;
  // 行内代码的内容也可能是反引号本身。排除两端定界符和 Markdown 去除的一对空格。
  const delimiter = !from && /^`+/.exec(raw)?.[0];
  if (delimiter) {
    const inner = raw.slice(delimiter.length, -delimiter.length);
    if (inner === child.value) return offset + delimiter.length;
    if (inner === ` ${child.value} `) return offset + delimiter.length + 1;
    return;
  }
  const start = raw.indexOf(child.value, from);
  if (start >= 0) return offset + start;
}

/** 在语法树中按原文位置插入标记，不能把链接地址里的命中错配给同名链接文字。 */
export function highlightMarkdown({ text, highlights }: { text: string; highlights?: Highlight[] }) {
  return (root: HtmlNode) => {
    let activeFound = false;
    const mark = (value: string, offset: number) => {
      const nodes: HtmlNode[] = [];
      let cursor = 0;
      for (const range of highlights ?? []) {
        const start = range.start - offset, end = range.end - offset;
        if (start >= value.length) break;
        if (start < 0 || end > value.length) continue;
        if (start > cursor) nodes.push({ type: "text", value: value.slice(cursor, start) });
        nodes.push({
          type: "element", tagName: "mark",
          properties: { className: ["search-highlight"], ariaCurrent: range.active ? "true" : undefined },
          children: [{ type: "text", value: value.slice(start, end) }],
        });
        if (range.active) activeFound = true;
        cursor = end;
      }
      if (cursor < value.length) nodes.push({ type: "text", value: value.slice(cursor) });
      return nodes;
    };
    const visit = (node: HtmlNode) => {
      if (!node.children) return;
      node.children = node.children.flatMap(child => {
        if (child.type === "text" && child.value) {
          const offset = sourceOffset(text, child, node);
          if (offset !== undefined) return mark(child.value, offset);
        } else visit(child);
        return [child];
      });
    };
    if (highlights?.length) visit(root);
    // 只有当前命中不可见时才退回原文。用文本节点保留源码，避免将它解释成 HTML。
    if (!activeFound && highlights?.some(range => range.active)) root.children = mark(text, 0);
    else root.children = [{ type: "element", tagName: "div", properties: { className: ["markdown-body"] }, children: root.children }];
  };
}

export function externalMarkdownLink(href: string): boolean {
  return /^(https?:\/\/|mailto:)/i.test(href);
}
