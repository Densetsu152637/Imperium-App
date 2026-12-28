// How much of the work a session shows on this phone: the same four levels as the desktop, chosen in
// Settings and kept on the phone. Normal until one is chosen.

import { isTranscriptView, type TranscriptView } from "@imperium/client";
import { useSyncExternalStore } from "react";

const KEY = "imperium.phone.transcriptView";

type Storage = { getItem: (key: string) => string | null; setItem: (key: string, value: string) => void };

export function createViewStore(storage: () => Storage | null) {
  let chosen: TranscriptView | null = null;
  const listeners = new Set<() => void>();
  return {
    get: (): TranscriptView => {
      if (chosen) return chosen;
      try {
        const saved = storage()?.getItem(KEY);
        chosen = isTranscriptView(saved) ? saved : "normal";
      } catch {
        chosen = "normal";
      }
      return chosen;
    },
    set: (view: TranscriptView): void => {
      chosen = view;
      try {
        storage()?.setItem(KEY, view);
      } catch {
        // Unavailable storage only means the choice is not remembered.
      }
      listeners.forEach((listener) => listener());
    },
    subscribe: (listener: () => void) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
  };
}

export const viewStore = createViewStore(() => (typeof window === "undefined" ? null : window.localStorage));

export const useTranscriptView = (): TranscriptView => useSyncExternalStore(viewStore.subscribe, viewStore.get, viewStore.get);
