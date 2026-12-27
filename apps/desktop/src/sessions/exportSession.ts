// Exporting a session's transcript (`session.export`, see docs/07-desktop-ui.md#exporting-transcripts):
// the call, and saving the result through the native save dialog in the desktop app or as a
// download in a browser build.

import { invoke, isTauri } from "@tauri-apps/api/core";

import type { ExportFormat, SessionExportParams, SessionExportResult } from "@imperium/protocol";

/** Anything that calls the daemon, such as the app's DaemonClient. */
export type ExportClient = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** Asks the daemon for a session's transcript; running and archived sessions both work. */
export function requestExport(
  client: ExportClient,
  sessionId: string,
  format: ExportFormat,
  options: { includeSubagents?: boolean } = {},
): Promise<SessionExportResult> {
  const params: SessionExportParams = {
    session_id: sessionId,
    format,
    ...(options.includeSubagents === undefined ? {} : { include_subagents: options.includeSubagents }),
  };
  return client.call<SessionExportResult>("session.export", params);
}

/** The media type a download of `format` is labelled with. */
export function exportMediaType(format: ExportFormat): string {
  return format === "json" ? "application/json" : "text/markdown";
}

/** Asks the user whether to go on despite an export's warning (the app's ConfirmDialog); true to save. */
export type ConfirmWarning = (warning: string) => Promise<boolean>;

/**
 * Saves an export: the save dialog in the desktop app, a download otherwise. False when cancelled.
 * In a browser a warning is put to `confirmWarning`; without one, an export with a warning is not saved.
 */
export async function saveExport(result: SessionExportResult, confirmWarning?: ConfirmWarning): Promise<boolean> {
  if (isTauri()) {
    // The shell opens the save dialog and writes only the file picked there.
    // A warning is confirmed by the shell before the dialog opens, where the page cannot skip it.
    return invoke<boolean>("save_export", {
      filename: result.filename,
      contents: result.content,
      warning: result.warning ?? null,
    });
  }
  // A browser has no shell to ask for us, so the page asks, in its own dialog.
  if (result.warning && !(await confirmWarning?.(result.warning))) return false;
  const url = URL.createObjectURL(new Blob([result.content], { type: exportMediaType(result.format) }));
  const link = document.createElement("a");
  link.href = url;
  link.download = result.filename;
  document.body.append(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(url);
  return true;
}

/** Saves a fetched session bundle where the user says, as `saveExport` does. False when cancelled. */
export async function saveBytes(filename: string, bytes: Uint8Array): Promise<boolean> {
  if (isTauri()) return invoke<boolean>("save_export", { filename, contents: "", warning: null, bytes: Array.from(bytes) });
  const url = URL.createObjectURL(new Blob([new Uint8Array(bytes)], { type: "application/zip" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  document.body.append(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(url);
  return true;
}

/**
 * Saves a small JSON file the app made itself (a layout preset, src/layout/presets.ts) through the
 * same save dialog or download as an export, with no warning to confirm. False when cancelled.
 */
export async function saveTextFile(filename: string, contents: string): Promise<boolean> {
  if (isTauri()) return invoke<boolean>("save_export", { filename, contents, warning: null });
  const url = URL.createObjectURL(new Blob([contents], { type: "application/json" }));
  const link = document.createElement("a");
  link.href = url;
  link.download = filename;
  document.body.append(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(url);
  return true;
}

/** Exports a session and saves it; false when the user cancelled the save. */
export async function exportSession(
  client: ExportClient,
  sessionId: string,
  format: ExportFormat,
  confirmWarning?: ConfirmWarning,
): Promise<boolean> {
  return saveExport(await requestExport(client, sessionId, format), confirmWarning);
}
