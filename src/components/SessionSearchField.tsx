import { useRef, useState } from "react";
import SearchField from "./SearchField";

interface Props {
  value: string;
  onChange: (value: string) => void;
  disabled: boolean;
}

/** 输入法组词期间只更新输入框，选定文字后才提交搜索。 */
export default function SessionSearchField({ value, onChange, disabled }: Props) {
  // 较旧的 WebKit 没有 InputEvent.isComposing。
  const composing = useRef(false);
  // 草稿只对开始组词时的关键词有效，外部重置后自动作废。
  const [draft, setDraft] = useState<{ base: string; text: string } | null>(null);
  const commit = (next: string) => {
    setDraft(null);
    if (next !== value) onChange(next);
  };
  return <SearchField placeholder="搜索会话或正文…" aria-label="搜索会话或正文" maxLength={256}
    value={draft?.base === value ? draft.text : value} disabled={disabled}
    onChange={next => composing.current ? setDraft({ base: value, text: next }) : commit(next)}
    onCompositionStart={() => { composing.current = true; }}
    onCompositionEnd={event => { composing.current = false; commit(event.currentTarget.value); }} />;
}
