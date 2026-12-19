import { useMemo, useState } from "react";
import { fragmentHighlights, type BlockMatches, type SessionMatch } from "../sessionFind";
import { attachmentLabel } from "../sessionContent";
import type { ContentBlock } from "../types";
import MessageText from "./MessageText";

function attachmentUrl(block: ContentBlock) {
  const source = block.source && typeof block.source === "object" ? block.source as Record<string, unknown> : {};
  const url = source.type === "base64" && typeof source.data === "string"
    ? `data:${source.media_type};base64,${source.data}`
    : block.image_url ?? block.url ?? block.uri;
  return url && /^data:image\/(?:png|jpeg|webp|gif);base64,[a-z0-9+/=\s]+$/i.test(url) ? url : undefined;
}

export function Attachment({ block }: { block: ContentBlock }) {
  const label = attachmentLabel(block);
  const src = attachmentUrl(block);
  return src ? <img className="message-image" src={src} alt={label} loading="lazy" /> : <span className="message-attachment">{label}</span>;
}

const FRAGMENT_LENGTH = 1500;

/** 仅在目标超出当前片段时换段，关闭查找后保留正在阅读的片段。 */
export function LongText({ text, matches, current, code = false, markdown = false }: {
  text: string;
  matches?: BlockMatches;
  current?: SessionMatch;
  code?: boolean;
  markdown?: boolean;
}) {
  const [fragment, setFragment] = useState({ start: 0, end: FRAGMENT_LENGTH });
  // 日志被重写或截短时，旧片段可能已完全越界。
  if (fragment.start > 0 && fragment.start >= text.length) setFragment({ start: 0, end: FRAGMENT_LENGTH });
  const start = text.length <= 3000 ? 0 : fragment.start;
  const end = text.length <= 3000 ? text.length : fragment.end;
  if (current && (current.start < start || current.end > end)) {
    const offset = current.end > FRAGMENT_LENGTH ? Math.max(0, current.start - 400) : 0;
    setFragment({ start: offset, end: Math.max(offset + FRAGMENT_LENGTH, current.end) });
  }
  const displayed = (start > 0 ? "…" : "") + text.slice(start, end) + (end < text.length ? "…" : "");
  const highlights = useMemo(() => matches && fragmentHighlights(matches, start, end, current),
    [matches, start, end, current]);
  return <>
    {start > 0 && <button type="button" className="content-action btn-ghost btn-sm" onClick={() => setFragment({ start: 0, end })}>显示前文</button>}
    <MessageText text={displayed} highlights={highlights} markdown={markdown}
      fallback={code ? <pre className="code">{displayed}</pre> : undefined} />
    {end < text.length && <button type="button" className="content-expand btn-sm"
      onClick={() => setFragment({ start, end: end + 15000 })}>显示更多</button>}
  </>;
}
