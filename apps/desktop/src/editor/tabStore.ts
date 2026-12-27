// The app-store document `editor`, as React sees it.

import { useMemo, useSyncExternalStore } from "react";

import { getDoc, setDoc, subscribeDoc } from "../shared/store.ts";
import { MAX_SESSIONS, readEditorDoc, type EditorDoc, type EditorPrefs, type Tab } from "./tabs.ts";

const subscribe = (listener: () => void) => subscribeDoc("editor", listener);
const snapshot = () => getDoc<unknown>("editor");

export const editorDoc = (): EditorDoc => readEditorDoc(snapshot());

export function useEditorDoc(): EditorDoc {
  const raw = useSyncExternalStore(subscribe, snapshot);
  return useMemo(() => readEditorDoc(raw), [raw]);
}

export function setEditorPrefs(change: Partial<EditorPrefs>): void {
  const doc = editorDoc();
  setDoc("editor", { ...doc, prefs: { ...doc.prefs, ...change } });
}

export function setSessionTabs(sessionId: string, tabs: Tab[]): void {
  const doc = editorDoc();
  const others = Object.entries(doc.sessions).filter(([id]) => id !== sessionId);
  const all = tabs.length > 0 ? [...others, [sessionId, tabs] as const] : others;
  setDoc("editor", { ...doc, sessions: Object.fromEntries(all.slice(-MAX_SESSIONS)) });
}
