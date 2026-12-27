// The rules of the editor's tabs and settings, and the shape of the app-store document `editor`
// (test/editorTabs.test.ts). It holds where each tab is, never any file text.

export const MAX_TABS = 20;
export const MAX_SESSIONS = 50;

export type Tab = { root: number; path: string; line?: number; column?: number };
export type EditorPrefs = { autoSave: boolean; wordWrap: boolean; tabSize: number; theme: string };
export type EditorDoc = { version: 1; prefs: EditorPrefs; sessions: Record<string, Tab[]> };

export const DEFAULT_PREFS: EditorPrefs = { autoSave: false, wordWrap: false, tabSize: 4, theme: "app" };

export const sameTab = (a: Tab, b: Tab): boolean => a.root === b.root && a.path === b.path;

const isCount = (value: unknown): value is number => Number.isInteger(value) && (value as number) >= 0;

function toTab(value: unknown): Tab | null {
  if (typeof value !== "object" || value === null) return null;
  const { root, path, line, column } = value as Record<string, unknown>;
  if (!isCount(root) || typeof path !== "string" || path === "") return null;
  return { root, path, ...(isCount(line) ? { line } : {}), ...(isCount(column) ? { column } : {}) };
}

/** The stored document, or the empty one when it is missing or damaged in its outline. */
export function readEditorDoc(value: unknown): EditorDoc {
  const empty: EditorDoc = { version: 1, prefs: { ...DEFAULT_PREFS }, sessions: {} };
  if (typeof value !== "object" || value === null || (value as { version?: unknown }).version !== 1) return empty;
  const { prefs, sessions } = value as { prefs?: Partial<Record<keyof EditorPrefs, unknown>>; sessions?: unknown };
  const result = empty;
  if (prefs && typeof prefs === "object") {
    if (typeof prefs.autoSave === "boolean") result.prefs.autoSave = prefs.autoSave;
    if (typeof prefs.wordWrap === "boolean") result.prefs.wordWrap = prefs.wordWrap;
    if (prefs.tabSize === 2 || prefs.tabSize === 4 || prefs.tabSize === 8) result.prefs.tabSize = prefs.tabSize;
    if (typeof prefs.theme === "string") result.prefs.theme = prefs.theme;
  }
  if (sessions && typeof sessions === "object") {
    for (const [id, tabs] of Object.entries(sessions).slice(-MAX_SESSIONS)) {
      if (!Array.isArray(tabs)) continue;
      const valid = tabs.map(toTab).filter((tab): tab is Tab => tab !== null).slice(-MAX_TABS);
      if (valid.length > 0) Object.defineProperty(result.sessions, id, { value: valid, enumerable: true, writable: true, configurable: true });
    }
  }
  return result;
}

/**
 * The tabs with `tab` open. An open one keeps its place and takes the new position; a new one goes
 * last, and over the cap the oldest clean tab closes. Null when every tab has unsaved text.
 */
export function withTab(tabs: Tab[], tab: Tab, dirty: (tab: Tab) => boolean): Tab[] | null {
  if (tabs.some((open) => sameTab(open, tab))) return tabs.map((open) => (sameTab(open, tab) ? tab : open));
  if (tabs.length < MAX_TABS) return [...tabs, tab];
  const oldest = tabs.findIndex((open) => !dirty(open));
  return oldest < 0 ? null : [...tabs.filter((_, index) => index !== oldest), tab];
}

/** The tabs without `tab`, and the one to show next (the neighbour on the right, else the left). */
export function withoutTab(tabs: Tab[], tab: Tab): { tabs: Tab[]; next: Tab | null } {
  const at = tabs.findIndex((open) => sameTab(open, tab));
  if (at < 0) return { tabs, next: null };
  const rest = tabs.filter((_, index) => index !== at);
  return { tabs: rest, next: rest[Math.min(at, rest.length - 1)] ?? null };
}
