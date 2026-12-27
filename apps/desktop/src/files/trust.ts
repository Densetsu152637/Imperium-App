// The one place the webview asks to trust a project: the desktop app's `projects_trust` command
// (src-tauri/src/file_write.rs), over the app's own connection on the daemon's local socket.

import { appBridge, withAttachedDaemon, type Bridge } from "../daemon/userCall.ts";

/** Folders the user answered *Not now* for, until the window closes. */
const declined = new Set<string>();

export const wasDeclined = (folder: string): boolean => declined.has(folder);
export const decline = (folder: string): void => void declined.add(folder);

export async function trustProject(path: string, bridge: Bridge = appBridge(), daemon?: () => string | null): Promise<void> {
  await withAttachedDaemon(bridge.invoke, daemon)("projects_trust", { path });
}
