import { Component, lazy, memo, Suspense, type ReactNode } from "react";
import type { Highlight } from "../conversationText";
import HighlightedText from "./HighlightedText";

const MarkdownContent = lazy(() => import("./MarkdownContent"));
interface Props { text: string; highlights?: Highlight[]; markdown: boolean; fallback?: ReactNode }

// 日志中的异常格式或资源加载失败只回退当前卡片，不能让整段历史白屏。
class MarkdownBoundary extends Component<{ fallback: ReactNode; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  render() {
    return this.state.failed ? this.props.fallback : this.props.children;
  }
}

export default memo(function MessageText({ text, highlights, markdown, fallback }: Props) {
  const plain = fallback ?? <HighlightedText text={text} highlights={highlights} />;
  if (!markdown) return plain;
  return <MarkdownBoundary key={text} fallback={plain}>
    <Suspense fallback={<div data-markdown-pending>{plain}</div>}>
      <MarkdownContent text={text} highlights={highlights} fallback={plain} />
    </Suspense>
  </MarkdownBoundary>;
});
