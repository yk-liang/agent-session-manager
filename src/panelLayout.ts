export type Panel = "sidebar" | "sessions";
export type PanelWidths = Record<Panel, number>;

export const DEFAULT_WIDTHS: PanelWidths = { sidebar: 220, sessions: 320 };
export const MIN_WIDTHS = { sidebar: 180, sessions: 260, content: 360 };
export const DIVIDER_WIDTH = 1;
const COLLAPSED_SIDEBAR_WIDTH = 48;

// 各页面都按会话页的三列计算宽度，切换页面时侧栏宽度保持不变。
export function fitPanelWidths(preferred: PanelWidths, width: number, sidebarCollapsed: boolean): PanelWidths {
  if (sidebarCollapsed) {
    const widths = { ...preferred, sidebar: COLLAPSED_SIDEBAR_WIDTH };
    if (width) widths.sessions = Math.min(widths.sessions, maxPanelWidth("sessions", widths, width, true));
    return widths;
  }
  if (width === 0) return preferred;
  const available = width - DIVIDER_WIDTH * 2 - MIN_WIDTHS.content;

  // 只压缩超出最小宽度的部分；窗口缩放不改写用户偏好，放大后可自动恢复。
  const sidebarExtra = preferred.sidebar - MIN_WIDTHS.sidebar;
  const sessionsExtra = preferred.sessions - MIN_WIDTHS.sessions;
  const extra = sidebarExtra + sessionsExtra;
  const room = Math.max(0, available - MIN_WIDTHS.sidebar - MIN_WIDTHS.sessions);
  const scale = extra > 0 ? Math.min(1, room / extra) : 1;
  return {
    sidebar: MIN_WIDTHS.sidebar + Math.floor(sidebarExtra * scale),
    sessions: MIN_WIDTHS.sessions + Math.floor(sessionsExtra * scale),
  };
}

export function maxPanelWidth(panel: Panel, widths: PanelWidths, width: number, sidebarCollapsed: boolean): number {
  const otherWidth = widths[panel === "sidebar" ? "sessions" : "sidebar"];
  const dividers = sidebarCollapsed ? 1 : 2;
  return Math.max(MIN_WIDTHS[panel], width - DIVIDER_WIDTH * dividers - otherWidth - MIN_WIDTHS.content);
}

export function resizePanel(panel: Panel, requested: number, widths: PanelWidths, width: number, sidebarCollapsed: boolean): PanelWidths {
  return { ...widths, [panel]: Math.round(Math.max(MIN_WIDTHS[panel], Math.min(requested, maxPanelWidth(panel, widths, width, sidebarCollapsed)))) };
}
