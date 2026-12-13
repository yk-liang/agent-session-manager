import { useEffect, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from "react";
import { ChartColumn, FolderOpen, MessagesSquare, SlidersHorizontal, type LucideIcon } from "lucide-react";
import UiIcon from "./UiIcon";

export type Page = "sessions" | "config" | "usage";

const PAGES: { page: Page; label: string; icon: LucideIcon }[] = [
  { page: "sessions", label: "会话", icon: MessagesSquare },
  { page: "config", label: "配置", icon: SlidersHorizontal },
  { page: "usage", label: "用量", icon: ChartColumn },
];

/** 指针离侧栏右缘多近时显示折叠把手。 */
const TOGGLE_REACH = 24;

interface Props {
  collapsed: boolean;
  onToggle: () => void;
  hostSwitcher?: ReactNode;
  agentSwitcher: ReactNode;
  page: Page;
  configAvailable: boolean;
  navigationDisabled: boolean;
  onNavigate: (page: Page) => void;
  dataDir?: { agentName: string; open: () => void };
  children?: ReactNode;
}

function SidebarItem({ icon, label, ...props }: { icon: LucideIcon; label: string } & ButtonHTMLAttributes<HTMLButtonElement>) {
  return <button type="button" className="sidebar-item" aria-label={label} {...props}>
    <UiIcon icon={icon} size={16} />
    <span className="sidebar-item-label">{label}</span>
  </button>;
}

export default function Sidebar({ collapsed, onToggle, hostSwitcher, agentSwitcher, page, configAvailable, navigationDisabled, onNavigate, dataDir, children }: Props) {
  const aside = useRef<HTMLElement>(null);
  const [toggleVisible, setToggleVisible] = useState(false);
  const toggleLabel = collapsed ? "展开侧栏" : "收起侧栏";

  // 跟踪指针位置而不在内容区上加透明热区，以免挡住会话列表的点击。
  useEffect(() => {
    const element = aside.current;
    if (!element) return;
    let pointerX: number | null = null;
    const update = () => setToggleVisible(pointerX !== null && pointerX <= element.getBoundingClientRect().right + TOGGLE_REACH);
    const track = (event: PointerEvent) => { pointerX = event.clientX; update(); };
    const leave = () => { pointerX = null; update(); };
    const root = document.documentElement;
    const observer = new ResizeObserver(update);
    observer.observe(element);
    document.addEventListener("pointermove", track);
    root.addEventListener("pointerleave", leave);
    return () => {
      observer.disconnect();
      document.removeEventListener("pointermove", track);
      root.removeEventListener("pointerleave", leave);
    };
  }, []);

  return (
    <aside ref={aside} className="sidebar" data-collapsed={collapsed}>
      {hostSwitcher}
      {agentSwitcher}
      <nav className="sidebar-nav" aria-label="页面">
        {PAGES.filter(item => item.page !== "config" || configAvailable).map(item => (
          <SidebarItem key={item.page} icon={item.icon} label={item.label} title={collapsed ? item.label : undefined}
            aria-current={item.page === page ? "page" : undefined} disabled={navigationDisabled}
            onClick={() => onNavigate(item.page)} />
        ))}
      </nav>
      <div className="sidebar-body">{children}</div>
      {dataDir && <footer className="sidebar-footer">
        <SidebarItem icon={FolderOpen} label="打开数据目录" title={`在访达中打开 ${dataDir.agentName} 数据目录`} onClick={dataDir.open} />
      </footer>}
      <button type="button" className="sidebar-toggle" data-visible={toggleVisible} title={toggleLabel} aria-label={toggleLabel}
        aria-expanded={!collapsed} onClick={onToggle} />
    </aside>
  );
}
