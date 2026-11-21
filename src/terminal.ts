export const terminalNames = { terminal: "Terminal", iterm2: "iTerm2", ghostty: "Ghostty" } as const;
export type TerminalApp = keyof typeof terminalNames;
export type TerminalPreference = "auto" | TerminalApp;
export const terminalPreferences: readonly TerminalPreference[] = ["auto", "terminal", "iterm2", "ghostty"];

export interface TerminalOptions {
  available: TerminalApp[];
  automatic: TerminalApp | null;
}
