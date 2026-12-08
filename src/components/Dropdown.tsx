import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type ReactNode } from "react";
import { Check, ChevronDown, ChevronsUpDown } from "lucide-react";
import UiIcon from "./UiIcon";
import SearchField from "./SearchField";
import useDismiss from "./useDismiss";

export interface DropdownOption {
  id: string;
  name: string;
  icon?: ReactNode;
  count?: number | null;
  status?: { tone?: "success" | "warning" | "error"; label: string };
}

interface Props {
  label: string;
  options: DropdownOption[];
  value: string | null;
  onChange: (id: string) => void;
  onOpen?: () => void;
  countUnit?: string;
  disabled?: boolean;
  placeholder?: string;
  searchLabel?: string;
  /** 由容器决定宽度并截断当前值；默认按最长选项定宽，切换时不跳动。 */
  fill?: boolean;
  className?: string;
  compact?: boolean;
  /** title：无边框的标题行，随容器截断；icon：只显示选中项图标，选单向右弹出。 */
  variant?: "field" | "title" | "icon";
}

function optionSummary(option: DropdownOption) {
  return option.status ? `${option.name}（${option.status.label}）` : option.name;
}

function optionIcon(option?: DropdownOption, fallback?: ReactNode) {
  const icon = option?.icon ?? fallback;
  if (!icon) return null;
  if (!option?.status?.tone) return icon;
  return (
    <span className="dropdown-icon">
      {icon}
      <span className="dropdown-status-dot" data-tone={option.status.tone} aria-hidden="true" />
    </span>
  );
}

function positionMenu(button: HTMLButtonElement, menu: HTMLDivElement, beside: boolean) {
  const anchor = button.getBoundingClientRect();
  const gap = 4, margin = 8;
  menu.style.setProperty("--dropdown-anchor-width", `${anchor.width}px`);
  if (beside) {
    menu.style.setProperty("--dropdown-available-height", `${window.innerHeight - margin * 2}px`);
    menu.style.left = `${anchor.right + margin}px`;
    menu.style.top = `${Math.max(margin, Math.min(anchor.top, window.innerHeight - margin - menu.offsetHeight))}px`;
    return;
  }
  const below = window.innerHeight - anchor.bottom - gap - margin;
  const above = anchor.top - gap - margin;
  menu.style.removeProperty("--dropdown-available-height");
  const opensBelow = menu.offsetHeight <= below || below >= above;
  menu.style.setProperty("--dropdown-available-height", `${Math.max(0, opensBelow ? below : above)}px`);
  const width = menu.getBoundingClientRect().width;
  const rightLimit = window.innerWidth - width - margin;
  const left = anchor.left <= rightLimit ? anchor.left : Math.min(anchor.right - width, rightLimit);
  menu.style.left = `${Math.max(margin, left)}px`;
  menu.style.top = `${opensBelow ? anchor.bottom + gap : anchor.top - gap - menu.offsetHeight}px`;
}

export default function Dropdown({ label, options, value, onChange, onOpen, countUnit, disabled = false,
  placeholder, searchLabel, fill = false, className, compact = false, variant = "field" }: Props) {
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const search = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeId, setActiveId] = useState<string | null>(null);
  const typeahead = useRef({ text: "", at: 0 });
  const unavailable = disabled || options.length === 0;
  const selected = options.find(option => option.id === value);
  const filter = open ? query.trim().toLocaleLowerCase() : "";
  const visible = filter ? options.filter(option => option.name.toLocaleLowerCase().includes(filter) ||
    option.id.toLocaleLowerCase().includes(filter)) : options;
  const active = visible.find(option => option.id === activeId) ?? (filter ? visible[0] : selected ?? visible[0]);
  const optionId = (id: string) => `${listId}-${encodeURIComponent(id)}`;
  const activeDescendant = open && active ? optionId(active.id) : undefined;

  useEffect(() => { setOpen(false); }, [value, unavailable]);
  useDismiss(open, [root], reason => {
    if (reason === "escape") trigger.current?.focus({ preventScroll: true });
    setOpen(false);
  }, { focusOutside: true, windowBlur: true });
  useLayoutEffect(() => {
    const button = trigger.current, popup = menu.current;
    if (!button || !popup) return;
    const position = () => positionMenu(button, popup, variant === "icon");
    const onScroll = ({ target }: Event) => {
      if (target instanceof HTMLElement) {
        if (!target.contains(button)) return;
        const anchor = button.getBoundingClientRect(), bounds = target.getBoundingClientRect();
        if (anchor.bottom <= bounds.top || anchor.top >= bounds.bottom) {
          setOpen(false);
          return;
        }
      }
      position();
    };
    position();
    window.addEventListener("resize", position);
    document.addEventListener("scroll", onScroll, true);
    const observer = new ResizeObserver(position);
    observer.observe(button);
    observer.observe(popup);
    return () => {
      window.removeEventListener("resize", position);
      document.removeEventListener("scroll", onScroll, true);
      observer.disconnect();
    };
  }, [open, variant]);
  useLayoutEffect(() => {
    if (open && searchLabel) search.current?.focus({ preventScroll: true });
  }, [open, searchLabel]);
  useLayoutEffect(() => {
    const items = list.current;
    const option = activeDescendant && document.getElementById(activeDescendant);
    if (!option || !items) return;
    // 只滚动选单内部，避免键盘导航把会话或用量页面一起滚走。
    if (option.offsetTop < items.scrollTop) items.scrollTop = option.offsetTop;
    else if (option.offsetTop + option.offsetHeight > items.scrollTop + items.clientHeight) {
      items.scrollTop = option.offsetTop + option.offsetHeight - items.clientHeight;
    }
  }, [activeDescendant, visible.length]);

  const show = (id = selected?.id ?? options[0]?.id) => {
    setQuery("");
    typeahead.current = { text: "", at: 0 };
    setActiveId(id ?? null);
    setOpen(true);
    onOpen?.();
    trigger.current?.focus({ preventScroll: true });
  };
  const close = () => {
    trigger.current?.focus({ preventScroll: true });
    setOpen(false);
  };
  const choose = (id: string) => {
    close();
    if (id !== value) onChange(id);
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (unavailable || event.nativeEvent.isComposing || event.metaKey || event.ctrlKey) return;
    const key = event.key;
    const typing = event.currentTarget === search.current;
    if (key === "Tab") {
      if (open) close();
      return;
    }
    if (key === "Enter" || (key === " " && !typing)) {
      event.preventDefault();
      if (!event.repeat) {
        if (!open) show();
        else if (active) choose(active.id);
      }
    } else if (["ArrowDown", "ArrowUp", "PageDown", "PageUp"].includes(key) ||
      (!typing && (key === "Home" || key === "End"))) {
      event.preventDefault();
      const first = key === "Home" || key === "PageUp", last = key === "End" || key === "PageDown";
      if (!open) {
        show(first ? options[0].id : last ? options[options.length - 1].id : undefined);
        return;
      }
      if (event.altKey && key === "ArrowUp" && active) { choose(active.id); return; }
      const index = visible.findIndex(option => option.id === active?.id);
      const next = first ? 0 : last ? visible.length - 1 : index + (key === "ArrowDown" ? 1 : -1);
      setActiveId(visible[Math.max(0, Math.min(visible.length - 1, next))]?.id ?? null);
      typeahead.current = { text: "", at: 0 };
    } else if (!searchLabel && key.length === 1 && !event.altKey) {
      event.preventDefault();
      const now = Date.now();
      const text = (open && now - typeahead.current.at < 700 ? typeahead.current.text : "") + key.toLocaleLowerCase();
      const prefix = [...text].every(char => char === text[0]) ? text[0] : text;
      const index = options.findIndex(option => option.id === (open ? active?.id : value));
      const start = Math.max(0, index + (prefix.length === 1 ? 1 : 0));
      const match = [...options.slice(start), ...options.slice(0, start)].find(option => option.name.toLocaleLowerCase().startsWith(prefix));
      if (open) setActiveId(match?.id ?? active?.id ?? null); else show(match?.id);
      typeahead.current = { text, at: now };
    }
  };

  const triggerLabel = selected?.status ? `${label}：${optionSummary(selected)}` : label;
  const triggerTitle = selected?.status ? optionSummary(selected) : variant === "icon" ? selected?.name ?? placeholder : undefined;

  return <div className={className ? `dropdown ${className}` : "dropdown"} data-variant={variant} ref={root}>
    <button ref={trigger} type="button" className={compact ? "dropdown-trigger btn-sm" : "dropdown-trigger"} role="combobox" aria-label={triggerLabel}
      value={value ?? ""} disabled={unavailable} aria-haspopup="listbox" aria-expanded={open}
      aria-controls={open ? listId : undefined} aria-activedescendant={searchLabel ? undefined : activeDescendant}
      title={triggerTitle}
      onKeyDown={onKeyDown} onMouseDown={event => { if (open) event.preventDefault(); }}
      onClick={() => { if (open) close(); else show(); }}>
      {optionIcon(selected, variant === "icon" && <UiIcon icon={ChevronsUpDown} />)}
      {variant !== "icon" && <>
        <span className="dropdown-value">
          <span title={triggerTitle ? undefined : selected?.name}>{selected?.name ?? placeholder}</span>
          {variant === "field" && !fill && options.map(option => <span key={option.id} className="dropdown-sizer" aria-hidden="true">{option.name}</span>)}
        </span>
        <UiIcon icon={variant === "title" ? ChevronsUpDown : ChevronDown} className="dropdown-chevron" />
      </>}
    </button>
    {open && <div ref={menu} className="dropdown-menu">
      {searchLabel && <SearchField ref={search} className="dropdown-search" role="combobox" tabIndex={-1}
        aria-label={searchLabel} placeholder={searchLabel} autoComplete="off" value={query}
        aria-autocomplete="list" aria-expanded="true" aria-controls={listId} aria-activedescendant={activeDescendant}
        onKeyDown={onKeyDown} onChange={value => { setQuery(value); setActiveId(null); }} />}
      <div ref={list} id={listId} className="dropdown-options" role="listbox" aria-label={label}>
        {visible.map(option => <button key={option.id} type="button" role="option" id={optionId(option.id)} value={option.id}
          className="dropdown-option" tabIndex={-1} aria-selected={option.id === value} data-active={option.id === active?.id}
          aria-label={option.status ? optionSummary(option) : countUnit ? option.name : undefined}
          aria-description={countUnit ? option.count == null ? "数量暂不可用" : `${option.count} ${countUnit}` : undefined}
          title={option.status ? optionSummary(option) : undefined}
          onMouseDown={event => event.preventDefault()} onPointerMove={() => setActiveId(option.id)} onClick={() => choose(option.id)}>
          {optionIcon(option)}
          <span className="dropdown-option-label" onMouseEnter={option.status ? undefined : ({ currentTarget }) => {
            const { scrollWidth, clientWidth } = currentTarget;
            if (scrollWidth > clientWidth) currentTarget.title = option.name;
            else currentTarget.removeAttribute("title");
          }}>{option.name}</span>
          {countUnit && <span className="dropdown-count" aria-hidden="true">
            {option.count == null ? "—" : option.count.toLocaleString("zh-CN")}
          </span>}
          <span className="dropdown-check">{option.id === value && <UiIcon icon={Check} />}</span>
        </button>)}
      </div>
      {!visible.length && <p className="dropdown-empty" role="status">没有匹配项</p>}
    </div>}
  </div>;
}
