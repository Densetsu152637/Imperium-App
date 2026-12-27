// The pure rules of saving from the editor: line endings, the size limit, when a file is read-only,
// what needs a confirmation, and the diff shown before a guarded save (test/editorSave.test.ts).

import type { FileEncoding, FileNeeds, FilesWriteBase, FilesWriteParams } from "@imperium/protocol";

/** The most a save sends, in bytes of UTF-8. */
export const SAVE_MAX_BYTES = 4 * 1024 * 1024;

export const TOO_LARGE_TO_SAVE = "The text is over 4 MiB, so it cannot be saved here.";
export const SERVER_READ_ONLY = "A server's files are read-only here.";
export const CUT_READ_ONLY = "Only the start of this file is loaded, so it is read-only.";
export const REFUSED_READ_ONLY = "Imperium Core does not allow saving this file.";

/** The text as the editor holds it: every line break is `\n`. */
export const normalise = (text: string): string => text.replace(/\r\n?/g, "\n");

/** What the daemon read of the file, as far as a save needs it. */
export type Disk = {
  hash?: string;
  fileId?: string;
  bom?: boolean;
  /** `lf`, `crlf`, `mixed` or `none`. */
  eol?: string;
  eolMajority?: string;
  writable?: boolean;
  refusal?: string;
  needs?: FileNeeds;
};

/**
 * The editor's text as it is saved. A `crlf` file keeps CRLF and an `lf` file LF; a `mixed` file
 * is saved with its majority ending. The final newline is the document's own.
 */
export function withEndings(text: string, eol: string | undefined, majority: string | undefined): string {
  const ending = eol === "crlf" || (eol === "mixed" && majority === "crlf") ? "\r\n" : "\n";
  return ending === "\n" ? text : text.replaceAll("\n", ending);
}

export const tooLargeToSave = (text: string): boolean =>
  text.length > SAVE_MAX_BYTES || new TextEncoder().encode(text).length > SAVE_MAX_BYTES;

/** Why the file is shown read-only, or null when it can be edited. */
export function readOnlyReason(disk: Disk, options: { onServer: boolean; cut: boolean }): string | null {
  if (options.onServer) return SERVER_READ_ONLY;
  if (options.cut) return disk.refusal ?? CUT_READ_ONLY;
  if (disk.writable !== true || disk.hash === undefined || disk.fileId === undefined) return disk.refusal ?? REFUSED_READ_ONLY;
  return null;
}

/** Whether a save must ask first: a `secret` file once per tab, a `harness` file every time. */
export const mustAsk = (needs: FileNeeds | undefined, confirmed: ReadonlySet<FileNeeds>): boolean =>
  needs !== undefined && (needs === "harness" || !confirmed.has(needs));

export function writeParams(
  file: { sessionId: string; root: number; path: string },
  text: string,
  disk: Disk,
  base: FilesWriteBase,
  encoding: string,
  needs: FileNeeds | undefined,
): FilesWriteParams {
  return {
    session_id: file.sessionId,
    root: file.root,
    path: file.path,
    base,
    text: withEndings(text, disk.eol, disk.eolMajority),
    encoding: encoding as FileEncoding,
    bom: disk.bom === true,
    ...(needs ? { confirmed: [needs] } : {}),
  };
}

export type DiffLine = { kind: "same" | "removed" | "added"; text: string };

/** The one changed block between two texts (their common start and end cut off), with a little context. */
export function changedBlock(before: string, after: string, context = 3): DiffLine[] {
  const a = normalise(before).split("\n");
  const b = normalise(after).split("\n");
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start += 1;
  let end = 0;
  while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end += 1;
  if (start === a.length && start === b.length) return [];
  const lines = (kind: DiffLine["kind"], texts: string[]) => texts.map((text) => ({ kind, text }));
  return [
    ...lines("same", a.slice(Math.max(0, start - context), start)),
    ...lines("removed", a.slice(start, a.length - end)),
    ...lines("added", b.slice(start, b.length - end)),
    ...lines("same", a.slice(a.length - end, a.length - end + context)),
  ];
}
