// The one place the webview saves a file: the desktop app's `files_write` command
// (src-tauri/src/file_write.rs), which carries `files.write` over the app's own connection on the
// daemon's local socket. No other source file may name the command (test/filesBridge.test.ts).

import type { FileNeeds, FilesWriteConflict, FilesWriteParams, FilesWriteResult } from "@imperium/protocol";

import { appBridge, type Bridge } from "../daemon/userCall.ts";

/** The daemon's `files.write` refusals the editor acts on. */
export const FILE_CONFLICT = -32011;
export const FILE_BUSY = -32012;
export const FILE_FORBIDDEN = -32005;

/** Why a save was not made. The app's own refusals have `code: null`. */
export type FilesWriteRefusal =
  | { code: typeof FILE_CONFLICT; message: string; data: FilesWriteConflict }
  | { code: typeof FILE_BUSY; message: string; data: unknown }
  | { code: typeof FILE_FORBIDDEN; message: string; data: { needs?: FileNeeds } | null }
  | { code: number | null; message: string; data: unknown };

/** What a save outside the desktop app says. */
export const SAVE_NEEDS_DESKTOP = "Open the Imperium desktop app to save files.";

export const isConflict = (refusal: FilesWriteRefusal): refusal is Extract<FilesWriteRefusal, { data: FilesWriteConflict }> =>
  refusal.code === FILE_CONFLICT;

/**
 * Saves a file of the daemon this window is attached to (`daemon`, its per-launch token). Rejects
 * with a `FilesWriteRefusal`.
 */
export async function writeFile(params: FilesWriteParams, daemon: string, bridge: Bridge = appBridge()): Promise<FilesWriteResult> {
  if (!bridge.inside) throw { code: null, message: SAVE_NEEDS_DESKTOP, data: null } satisfies FilesWriteRefusal;
  return (await bridge.invoke("files_write", { daemon, params })) as FilesWriteResult;
}
