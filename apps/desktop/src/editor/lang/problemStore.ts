// The servers' published lists, by file, for the open editor and the Problems view. One
// subscription a client; `lang.show_document` is handed to the listener that opens a tab.

import type { LangDiagnosticsEvent, LangShowDocument } from "@imperium/protocol";

import { pathKey } from "./server.ts";

export type Published = LangDiagnosticsEvent;

type Notifications = { onNotification: (listener: (notification: { method: string; params?: unknown }) => void) => () => void };

const MAX_FILES = 500;
const files = new Map<string, Published>();
const listeners = new Set<() => void>();
const published: { list: Published[] } = { list: [] };

const changed = () => {
  published.list = [...files.values()].filter((file) => file.diagnostics.length > 0);
  listeners.forEach((listener) => listener());
};

export const publishedFor = (path: string): Published | undefined => files.get(pathKey(path));

export const allPublished = (): Published[] => published.list;

export function subscribeProblems(listener: () => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

export function takeNotification(notification: { method: string; params?: unknown }, show?: (document: LangShowDocument) => void): void {
  if (notification.method === "lang.diagnostics") {
    const event = notification.params as Published;
    const key = pathKey(event.path);
    files.delete(key);
    files.set(key, event);
    if (files.size > MAX_FILES) files.delete(files.keys().next().value!);
    changed();
  } else if (notification.method === "lang.paused") {
    for (const [key, file] of files) files.set(key, { ...file, stale: true });
    changed();
  } else if (notification.method === "lang.show_document") {
    show?.(notification.params as LangShowDocument);
  }
}

export function watchLanguage(client: Notifications, show: (document: LangShowDocument) => void): () => void {
  const stop = client.onNotification((notification) => takeNotification(notification, show));
  return () => {
    stop();
    files.clear();
    changed();
  };
}
