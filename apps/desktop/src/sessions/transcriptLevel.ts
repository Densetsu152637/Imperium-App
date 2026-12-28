// How much of the work a session shows: the level in Settings, or one chosen for a session, kept on
// this computer by session id (the last 200) and never sent to the daemon; what the model sees does
// not change. The session panel and a subagent's view follow the same level.

import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";

import { isTranscriptView, nextTranscriptView, transcriptViewLabel, type TranscriptView } from "@imperium/client";

import { isCapturing, triggers, type ShortcutOverrides } from "../settings/shortcuts.ts";

const KEY = "imperium.sessionViews";
export const KEPT_SESSIONS = 200;

type Storage = { getItem: (key: string) => string | null; setItem: (key: string, value: string) => void };

/** The choices by session, oldest first; `storage` is null where there is none. */
export function createSessionViews(storage: () => Storage | null) {
  let choices: Map<string, TranscriptView> | null = null;
  const listeners = new Set<() => void>();
  const load = (): Map<string, TranscriptView> => {
    if (choices) return choices;
    choices = new Map();
    try {
      const saved: unknown = JSON.parse(storage()?.getItem(KEY) ?? "[]");
      for (const [id, view] of saved as [unknown, unknown][]) if (typeof id === "string" && isTranscriptView(view)) choices.set(id, view);
    } catch {
      // Nothing readable was kept: every session follows Settings.
    }
    return choices;
  };
  return {
    /** The level chosen for this session; null follows Settings. */
    get: (sessionId: string): TranscriptView | null => load().get(sessionId) ?? null,
    set: (sessionId: string, view: TranscriptView | null): void => {
      const all = load();
      all.delete(sessionId);
      if (view) all.set(sessionId, view);
      for (const id of all.keys()) {
        if (all.size <= KEPT_SESSIONS) break;
        all.delete(id);
      }
      try {
        storage()?.setItem(KEY, JSON.stringify([...all]));
      } catch {
        // Unavailable storage only means nothing is remembered.
      }
      listeners.forEach((listener) => listener());
    },
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
}

export const sessionViews = createSessionViews(() => (typeof window === "undefined" ? null : window.localStorage));

export const useChosenView = (sessionId: string): TranscriptView | null =>
  useSyncExternalStore(sessionViews.subscribe, () => sessionViews.get(sessionId), () => null);

/**
 * The level a session shows, the shortcut that steps it (Ctrl+O by default), and the words that
 * announce a new level: empty until it changes, and again for another session.
 */
export function useTranscriptLevel(sessionId: string, fromSettings: TranscriptView, shortcuts: ShortcutOverrides): { level: TranscriptView; announcement: string } {
  const level = useChosenView(sessionId) ?? fromSettings;
  const [seen, setSeen] = useState({ sessionId, level, announcement: "" });
  if (seen.sessionId !== sessionId) setSeen({ sessionId, level, announcement: "" });
  else if (seen.level !== level) setSeen({ sessionId, level, announcement: `Session output: ${transcriptViewLabel(level)}` });
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (isCapturing() || !triggers(event, shortcuts, "transcript.cycle")) return;
      event.preventDefault();
      sessionViews.set(sessionId, nextTranscriptView(sessionViews.get(sessionId) ?? fromSettings));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [sessionId, fromSettings, shortcuts]);
  return { level, announcement: seen.announcement };
}

/**
 * Keeps the reader's place when the level changes: the messages and cards in view stay in the page at
 * every level, so the first of them that is still there afterwards is put back where it was. While the
 * view follows the newest output there is no place to keep. The transcript is a live region: while the
 * new level's rows go in it is off, so that a screen reader hears the announcement and not the rows.
 */
export function useKeptPlace(transcript: RefObject<HTMLElement | null>, level: TranscriptView, reading: boolean): void {
  const drawn = useRef(level);
  const place = useRef<{ row: Element; offset: number }[]>([]);
  const container = transcript.current;
  // Read while rendering: the page still holds the rows of the level before.
  if (drawn.current !== level && container) {
    drawn.current = level;
    container.setAttribute("aria-live", "off");
    const top = container.getBoundingClientRect().top;
    place.current = reading
      ? Array.from(container.children)
          .filter((row) => !row.classList.contains("tool") && !row.classList.contains("thinking"))
          .map((row) => ({ row, offset: row.getBoundingClientRect().top - top }))
          .filter(({ row, offset }) => offset + row.getBoundingClientRect().height > 0)
      : [];
  }
  useLayoutEffect(() => {
    const element = transcript.current;
    const kept = place.current.find(({ row }) => row.isConnected);
    place.current = [];
    if (!element || !kept) return;
    const moved = kept.row.getBoundingClientRect().top - element.getBoundingClientRect().top - kept.offset;
    if (Math.abs(moved) >= 1) element.scrollBy({ top: moved, behavior: "instant" });
  }, [level, transcript]);
  // Live again once the accessibility tree has taken the rows in.
  useEffect(() => {
    const element = transcript.current;
    if (element?.getAttribute("aria-live") !== "off") return;
    const timer = window.setTimeout(() => element.setAttribute("aria-live", "polite"), 100);
    return () => window.clearTimeout(timer);
  }, [level, transcript]);
}
