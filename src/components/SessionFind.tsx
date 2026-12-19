import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { ArrowDown, ArrowUp, Search, X } from "lucide-react";
import { findSessionMatches, initialMatch, matchAt, restoreSelection, type FindContent, type SessionMatch } from "../sessionFind";
import type { ConversationSearchTarget } from "../types";
import { useStableCallback } from "../useStableCallback";
import UiIcon from "./UiIcon";

interface FindRequest {
  query: string;
  target?: ConversationSearchTarget;
  index?: number;
}

function fromList(target: ConversationSearchTarget | null) {
  const query = target?.query ?? "";
  const request: FindRequest = { query, target: target ?? undefined };
  return { target, draft: query, request, open: !!target, manual: false };
}

export function useSessionFind(
  content: FindContent, target: ConversationSearchTarget | null,
  markdown: boolean, jumpTo: (index: number, options: { match: true }) => void,
  toast: (msg: string, isError?: boolean) => void,
) {
  const [state, setState] = useState(() => fromList(target));
  const [composing, setComposing] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);

  // 列表带入的条件跟随列表清空。用户在正文另行查找后，两边互不干扰。
  if (state.target !== target) {
    setState(!target && state.manual ? { ...state, target } : fromList(target));
    setComposing(false);
  }
  const { open, draft, request } = state;
  const query = open ? request.query : "";
  const pending = open && draft.trim() !== query;
  useEffect(() => {
    if (!pending || composing) return;
    const timer = setTimeout(() => setState(current => ({
      ...current, request: { query: draft.trim() },
    })), draft.trim() ? 120 : 0);
    return () => clearTimeout(timer);
  }, [pending, composing, draft]);

  const results = useMemo(() => findSessionMatches(content, query), [content, query]);
  const { total, byBlock } = results;
  // 记录首次定位和每次移动后的身份。只更换正文数据时恢复原命中，不发起新的滚动请求。
  const [cursor, setCursor] = useState<{
    request: FindRequest;
    results: typeof results;
    match?: SessionMatch;
  }>();
  let current = cursor?.match;
  if (cursor?.request !== request || cursor.results !== results) {
    if (cursor?.request === request && current) current = restoreSelection(results, current);
    else if (request.target) current = initialMatch(results, content, request.target);
    else current = matchAt(results, request.index ?? 0);
    setCursor({ request, results, match: current });
  }
  const index = current?.index ?? -1;

  // 刷新只重算结果，只有显式查找、切换匹配或显示模式变更才触发滚动。
  const reveal = useStableCallback(() => {
    if (current) jumpTo(current.eventIndex, { match: true });
    else if (state.target && !state.manual && open) toast("会话内容已变化，请重新搜索。", true);
  });
  useEffect(() => {
    if (open && request.query) reveal();
  }, [open, request, markdown, reveal]);

  const show = () => {
    if (input.current) {
      input.current.focus({ preventScroll: true });
      input.current.select();
    } else {
      setState({ ...state, open: true, manual: true });
    }
  };
  useLayoutEffect(() => {
    if (open && state.manual) {
      input.current?.focus({ preventScroll: true });
      input.current?.select();
    }
  }, [open]);
  const close = () => {
    if (document.activeElement?.closest(".session-find")) trigger.current?.focus({ preventScroll: true });
    setState({ ...state, open: false, draft: query, request: { query, index: Math.max(0, index) } });
    setComposing(false);
  };
  const move = (delta: number) => {
    if (!pending && !total) return;
    // 防抖期间按键等同于先完成查找再移动，Shift+Enter 从新结果的第一处回到末尾。
    setState({ ...state, request: { query: draft.trim(), index: (pending ? 0 : index) + delta } });
  };

  // 打开会话后焦点可能仍在列表卡片，快捷键需在窗口接收。弹窗和其他输入框保留自己的 Esc。
  const onKeyDown = useStableCallback((event: KeyboardEvent) => {
    if (event.defaultPrevented || event.isComposing || composing || event.altKey) return;
    const mod = event.metaKey || event.ctrlKey;
    const key = event.key.toLowerCase();
    if (!mod && key !== "escape" && key !== "enter") return;
    if (document.querySelector('[aria-modal="true"]')) return;
    // WebKit 点击卡片后可能让焦点停在 body。其他会话卡片和操作按钮仍用 Enter 激活。
    const enter = key === "enter" && (event.target === input.current || event.target === document.body
      || event.target instanceof Element && event.target.matches('.session-card-open[aria-current="true"]'));
    if (mod && key === "f" && !event.shiftKey) {
      event.preventDefault();
      show();
    } else if (open && ((mod && key === "g") || enter)) {
      event.preventDefault();
      move(event.shiftKey ? -1 : 1);
    } else if (open && key === "escape") {
      if (event.target !== input.current && event.target instanceof Element && event.target.closest("input, textarea, [contenteditable]")) return;
      event.preventDefault();
      close();
    }
  });
  useEffect(() => {
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onKeyDown]);

  return {
    open, current, byBlock,
    trigger: <button type="button" ref={trigger} className="btn-icon btn-ghost" aria-label="在会话中查找"
      title="在会话中查找（⌘F）" aria-expanded={open} onClick={show}><UiIcon icon={Search} /></button>,
    bar: open && <div className="session-find" role="search" aria-label="会话内查找">
      <input ref={input} className="control-input input-sm" placeholder="在会话中查找…" aria-label="在会话中查找"
        maxLength={256} value={draft} onChange={event => setState({ ...state, draft: event.target.value, manual: true })}
        onCompositionStart={() => setComposing(true)} onCompositionEnd={() => setComposing(false)} />
      <span role="status" aria-live="polite">{pending ? "…" : query ? `${index + 1}/${total}` : ""}</span>
      <button type="button" className="btn-icon btn-ghost" aria-label="上一处匹配" title="上一处匹配（⇧Enter）"
        disabled={pending || !total} onClick={() => move(-1)}><UiIcon icon={ArrowUp} /></button>
      <button type="button" className="btn-icon btn-ghost" aria-label="下一处匹配" title="下一处匹配（Enter）"
        disabled={pending || !total} onClick={() => move(1)}><UiIcon icon={ArrowDown} /></button>
      <button type="button" className="btn-icon btn-ghost" aria-label="关闭查找" title="关闭查找（Esc）"
        onClick={close}><UiIcon icon={X} /></button>
    </div>,
  };
}
