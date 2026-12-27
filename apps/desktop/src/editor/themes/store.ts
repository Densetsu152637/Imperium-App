// The app-store document `editor-themes`: the themes the user imported.

import { useMemo, useSyncExternalStore } from "react";

import { getDoc, setDoc, subscribeDoc } from "../../shared/store.ts";
import { MAX_THEMES, readThemes, type Theme } from "./importer.ts";

const subscribe = (listener: () => void) => subscribeDoc("editor-themes", listener);
const snapshot = () => getDoc<unknown>("editor-themes");

export function useThemes(): Theme[] {
  const raw = useSyncExternalStore(subscribe, snapshot);
  return useMemo(() => readThemes(raw), [raw]);
}

/** Adds or replaces a theme; false when there is no room. */
export function saveTheme(theme: Theme): boolean {
  const others = readThemes(snapshot()).filter((other) => other.id !== theme.id);
  if (others.length >= MAX_THEMES) return false;
  setDoc("editor-themes", { version: 1, themes: [...others, theme] });
  return true;
}

export function removeTheme(id: string): void {
  setDoc("editor-themes", { version: 1, themes: readThemes(snapshot()).filter((theme) => theme.id !== id) });
}
