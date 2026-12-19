import { Fragment } from "react";
import { matchRanges, type Highlight } from "../conversationText";

export default function HighlightedText({ text, query, highlights }: {
  text: string;
  query?: string;
  highlights?: Highlight[];
}) {
  // 列表摘要直接匹配。正文传入精确范围，避免截断和省略号改变匹配位置。
  const ranges: Highlight[] | undefined = highlights ?? (query
    ? matchRanges(text, query).map(([start, end]) => ({ start, end }))
    : undefined);
  if (!ranges?.length) return <>{text}</>;
  let previous = 0;
  const parts = ranges.map(({ start, end, active }) => {
    const before = text.slice(previous, start);
    previous = end;
    return (
      <Fragment key={start}>
        {before}
        <mark className="search-highlight" aria-current={active || undefined}>{text.slice(start, end)}</mark>
      </Fragment>
    );
  });
  return <>{parts}{text.slice(previous)}</>;
}
