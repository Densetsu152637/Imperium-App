// What the Files panel makes of a file read (`files.read`, `FileContent`): the whole read in 1 MiB
// pages up to a cap, the view model of each kind (text, binary, image, an image too large to
// show), the markers for bidirectional controls and zero-width characters (the "trojan source"
// case), the paths the panel copies, and which finished tool calls changed the open file. Pure
// apart from the calls it is handed, so node's test runner covers it (test/filesView.test.ts).

import type { FileContent, FileEncoding, FileRoot, FilesReadParams, SessionFile } from "@imperium/protocol";

import type { Disk } from "../editor/save.ts";
import type { GatedMethod } from "../daemon/userCall.ts";

/** The `files.*` calls the window makes; the app must make each of them for it (`GATED_METHODS`). */
export type FileMethod = Extract<GatedMethod, `files.${string}`>;

/** The calls a read makes (caller.ts). */
export type FileCaller = { call<Result>(method: FileMethod, params?: unknown): Promise<Result> };

const KIB = 1024;
const MIB = 1024 * KIB;

/** The most text the viewer loads, in reads of [`PAGE_BYTES`]; a larger file shows its start and says so. */
export const TEXT_CAP_BYTES = 4 * MIB;
/** One read: the most the daemon returns at a time. */
export const PAGE_BYTES = MIB;
/** Above this size, or with a line over [`HIGHLIGHT_LINE_CHARS`], the text is shown without highlighting. */
export const HIGHLIGHT_MAX_BYTES = MIB;
export const HIGHLIGHT_LINE_CHARS = 10_000;

/** Formats a byte count the way the panel says it: `4 MiB`, `812 bytes`. */
export function formatBytes(bytes: number): string {
  if (bytes < KIB) return `${bytes} ${bytes === 1 ? "byte" : "bytes"}`;
  const [value, unit] = bytes < MIB ? [bytes / KIB, "KiB"] : bytes < 1024 * MIB ? [bytes / MIB, "MiB"] : [bytes / (1024 * MIB), "GiB"];
  return `${Number.isInteger(value) ? value : value.toFixed(1)} ${unit}`;
}

/** `utf-16le` as `UTF-16 LE`; an unknown label is shown as the daemon wrote it, upper-cased. */
export function encodingLabel(encoding: string | undefined): string {
  switch ((encoding ?? "utf-8").toLowerCase()) {
    case "utf-8":
      return "UTF-8";
    case "utf-16le":
      return "UTF-16 LE";
    case "utf-16be":
      return "UTF-16 BE";
    default:
      return (encoding ?? "").toUpperCase();
  }
}

/** The encodings `files.read` reports, as `files.write` takes them: the two are spelled differently. */
const WIRE_ENCODINGS: Readonly<Record<string, FileEncoding>> = { "utf-8": "utf8", "utf-16le": "utf16le", "utf-16be": "utf16be" };

// ---- markers ------------------------------------------------------------------------------------

/** How the viewer names a character it draws as a marker. */
export type MarkerClass = "bidi" | "zero-width" | "other";

type Named = { name: string; kind: MarkerClass };

/** The characters drawn as visible markers: those that change how text reads, or hide in it. */
const NAMED: Readonly<Record<number, Named>> = {
  0x061c: { name: "Arabic letter mark", kind: "bidi" },
  0x200e: { name: "Left-to-right mark", kind: "bidi" },
  0x200f: { name: "Right-to-left mark", kind: "bidi" },
  0x202a: { name: "Left-to-right embedding", kind: "bidi" },
  0x202b: { name: "Right-to-left embedding", kind: "bidi" },
  0x202c: { name: "Pop directional formatting", kind: "bidi" },
  0x202d: { name: "Left-to-right override", kind: "bidi" },
  0x202e: { name: "Right-to-left override", kind: "bidi" },
  0x2066: { name: "Left-to-right isolate", kind: "bidi" },
  0x2067: { name: "Right-to-left isolate", kind: "bidi" },
  0x2068: { name: "First strong isolate", kind: "bidi" },
  0x2069: { name: "Pop directional isolate", kind: "bidi" },
  0x00ad: { name: "Soft hyphen", kind: "zero-width" },
  0x180e: { name: "Mongolian vowel separator", kind: "zero-width" },
  0x200b: { name: "Zero-width space", kind: "zero-width" },
  0x200c: { name: "Zero-width non-joiner", kind: "zero-width" },
  0x200d: { name: "Zero-width joiner", kind: "zero-width" },
  0x2060: { name: "Word joiner", kind: "zero-width" },
  0xfeff: { name: "Zero-width no-break space", kind: "zero-width" },
  0x2028: { name: "Line separator", kind: "other" },
  0x2029: { name: "Paragraph separator", kind: "other" },
};

/** Ranges of invisible characters that have no single name: [first, last, name]. All count as zero-width. */
const INVISIBLE_RANGES: readonly (readonly [number, number, string])[] = [
  [0x034f, 0x034f, "Combining grapheme joiner"],
  [0x115f, 0x1160, "Hangul filler"],
  [0x2061, 0x2064, "Invisible operator"],
  [0x206a, 0x206f, "Deprecated format control"],
  [0x3164, 0x3164, "Hangul filler"],
  [0xfe00, 0xfe0f, "Variation selector"],
  [0xffa0, 0xffa0, "Halfwidth Hangul filler"],
  [0xe0000, 0xe007f, "Tag character"],
  [0xe0100, 0xe01ef, "Variation selector"],
];

const invisibleRange = (code: number) => INVISIBLE_RANGES.find(([first, last]) => code >= first && code <= last);

/**
 * Every character the viewer marks, as a regular expression with a character class: the named
 * ones above, the invisible ranges, the C0 and C1 control characters except the tab, and the
 * specials block. Shared by the editor (it draws a marker for each) and by `markerCounts` (it
 * counts them), so the notice and the markers cannot disagree. Unicode mode: the tag block is
 * outside the first plane.
 */
export const MARKED_CHARS =
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f\u00ad\u034f\u061c\u115f\u1160\u180e\u200b-\u200f\u2028\u2029\u202a-\u202e\u2060-\u2064\u2066-\u206f\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff9-\ufffc\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}]/u;

/** A fresh global copy of `MARKED_CHARS` (the flag keeps its Unicode mode). */
const markedAll = (): RegExp => new RegExp(MARKED_CHARS.source, "gu");

const hex = (code: number): string => `U+${code.toString(16).toUpperCase().padStart(4, "0")}`;

/** `U+202E`, and a name for the characters that have one. */
export function markerLabel(code: number): { code: string; name: string } {
  const named = NAMED[code];
  if (named) return { code: hex(code), name: named.name };
  const range = invisibleRange(code);
  if (range) return { code: hex(code), name: range[2] };
  if (code === 0x7f || (code >= 0x80 && code <= 0x9f) || code < 0x20) return { code: hex(code), name: "Control character" };
  return { code: hex(code), name: "Special character" };
}

const kindOf = (code: number): MarkerClass => NAMED[code]?.kind ?? (invisibleRange(code) ? "zero-width" : "other");

export type MarkerCounts = { bidi: number; zeroWidth: number; other: number };

/** How many of each kind of marked character `text` holds. */
export function markerCounts(text: string): MarkerCounts {
  const counts: MarkerCounts = { bidi: 0, zeroWidth: 0, other: 0 };
  for (const match of text.matchAll(markedAll())) {
    const kind = kindOf(match[0].codePointAt(0) ?? 0);
    if (kind === "bidi") counts.bidi += 1;
    else if (kind === "zero-width") counts.zeroWidth += 1;
    else counts.other += 1;
  }
  return counts;
}

/** The notice's sentence for what a file holds, or null when it holds none of the dangerous kinds (bidirectional controls, zero-width characters). */
export function markerNotice(counts: MarkerCounts): string | null {
  const parts: string[] = [];
  if (counts.bidi > 0) parts.push(`${counts.bidi} bidirectional control ${counts.bidi === 1 ? "character" : "characters"}`);
  if (counts.zeroWidth > 0) parts.push(`${counts.zeroWidth} zero-width ${counts.zeroWidth === 1 ? "character" : "characters"}`);
  if (parts.length === 0) return null;
  return `This file contains ${parts.join(" and ")}, shown as markers. They can change how code reads without changing what it does.`;
}

/** A file name or path as text, with each marked character written out (`U+202E`), so a name cannot hide in the panel's own chrome. */
export function visibleName(name: string): string {
  return name.replace(markedAll(), (char) => `‹${hex(char.codePointAt(0) ?? 0)}›`);
}

// ---- view models --------------------------------------------------------------------------------

/** What the panel draws for a file. */
export type FileView =
  | {
      kind: "text";
      text: string;
      /** What a save sends. `encodingName` is for display only. */
      encoding: FileEncoding;
      encodingName: string;
      /** Bytes in the file. */
      size: number;
      lines: number;
      /** Set when the file is longer than what was loaded. */
      cut: { shown: number; total: number } | null;
      highlight: boolean;
      /** Set when the editor should ask about trusting the project (`project_trusted: false`). */
      askTrust?: true;
      /** Invalid bytes shown as U+FFFD, or whatever else the daemon said. */
      note: string | null;
      markers: MarkerCounts;
      /** What a save needs of the read (editor/save.ts). */
      disk: Disk;
    }
  | { kind: "binary"; size: number; reason: string }
  | { kind: "image"; size: number; mime: string; src: string; note: string | null }
  /** An image the daemon found but did not send (over 10 MiB). */
  | { kind: "image-large"; size: number; note: string };

/** Image types the daemon sniffs; anything else it sends is not drawn. */
const IMAGE_MIMES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/x-icon"]);
const BASE64 = /^[A-Za-z0-9+/=\r\n]*$/;

const countLines = (text: string): number => {
  if (text === "") return 1;
  let lines = 1;
  for (let at = text.indexOf("\n"); at >= 0; at = text.indexOf("\n", at + 1)) lines += 1;
  return lines;
};

/** The longest line of `text`, in characters. */
export function longestLine(text: string): number {
  let longest = 0;
  let start = 0;
  for (let at = text.indexOf("\n"); ; at = text.indexOf("\n", start)) {
    const end = at < 0 ? text.length : at;
    if (end - start > longest) longest = end - start;
    if (at < 0) return longest;
    start = at + 1;
  }
}

/**
 * The view of one read, or of the pages of one text read joined: `text` replaces the first
 * page's text. Highlighting is off for a file over [`HIGHLIGHT_MAX_BYTES`] or with a line over
 * [`HIGHLIGHT_LINE_CHARS`] characters.
 */
export function viewOf(content: FileContent, text: string = content.text ?? "", loadedBytes: number = content.next_offset ?? content.size): FileView {
  if (content.kind === "binary") {
    return { kind: "binary", size: content.size, reason: content.note ?? "The file holds bytes that are not text." };
  }
  if (content.kind === "image") {
    const image = content.image;
    if (!image) return { kind: "image-large", size: content.size, note: content.note ?? "The image is too large to show." };
    if (!IMAGE_MIMES.has(image.mime) || !BASE64.test(image.data)) {
      return { kind: "binary", size: content.size, reason: "The image is not in a format the viewer draws." };
    }
    return { kind: "image", size: content.size, mime: image.mime, src: `data:${image.mime};base64,${image.data}`, note: content.note ?? null };
  }
  const cut = loadedBytes < content.size ? { shown: loadedBytes, total: content.size } : null;
  const encoding = WIRE_ENCODINGS[(content.encoding ?? "utf-8").toLowerCase()];
  const encodingName = encodingLabel(content.encoding);
  return {
    kind: "text",
    text,
    encoding: encoding ?? "utf8",
    encodingName,
    size: content.size,
    lines: countLines(text),
    cut,
    highlight: content.size <= HIGHLIGHT_MAX_BYTES && longestLine(text) <= HIGHLIGHT_LINE_CHARS,
    note: content.note ?? null,
    markers: markerCounts(text),
      disk: {
        hash: content.hash,
        fileId: content.file_id,
        bom: content.bom,
        eol: content.eol,
        eolMajority: content.eol_majority,
        // An encoding a save cannot name is never saved as another one.
        writable: encoding === undefined ? false : content.writable,
        refusal: encoding === undefined ? `A ${encodingName} file cannot be saved here.` : content.write_refusal,
        needs: content.needs,
      },
    ...(content.project_trusted === false && { askTrust: true as const }),
  };
}

/** The sentence under a cut-off file. */
export const cutNotice = (cut: { shown: number; total: number }): string =>
  `Showing the first ${formatBytes(cut.shown)} of ${formatBytes(cut.total)}. The rest is not loaded.`;

// ---- reading ------------------------------------------------------------------------------------

/** JSON-RPC's code for a request the daemon will not serve as asked. */
const INVALID_PARAMS = -32602;

export type ReadResult =
  /** The etag is the one the caller already has: nothing else was read. */
  | { status: "unchanged"; etag: string }
  | { status: "read"; etag: string; view: FileView; modifiedMs: number };

/**
 * Reads the file `path` of `root` in `sessionId`. The first read names neither `offset` nor
 * `length`: only that one is the daemon's editable read, which gives a text file of at most 4 MiB
 * whole, and an image or binary file as ever. Anything else comes as a first page (so does every
 * text file from an older daemon), and text is then read up to [`TEXT_CAP_BYTES`] in pages that
 * follow each `next_offset`. A read whose etag is `known` stops at the first read. A file that changes between pages is read again from the
 * start, once; the second attempt is kept whatever happens.
 *
 * The editable read is judged more strictly than a page: it refuses, among others, a file mounted
 * by itself and a Windows short name. A file whose whole read is refused this way but whose first
 * page is not is shown from its pages, read-only, with the refusal as the reason.
 */
export async function readFile(
  caller: FileCaller,
  sessionId: string,
  root: number,
  path: string,
  known: string | null = null,
): Promise<ReadResult> {
  const read = (offset?: number): Promise<FileContent> => {
    const params: FilesReadParams = { session_id: sessionId, root, path, ...(offset === undefined ? {} : { offset, length: PAGE_BYTES }) };
    return caller.call<FileContent>("files.read", params);
  };
  for (let attempt = 0; ; attempt += 1) {
    let refused: string | null = null;
    let first = await read().catch(async (failure: unknown) => {
      if ((failure as { code?: unknown }).code !== INVALID_PARAMS) throw failure;
      // A file no page shows either keeps the first answer.
      const page = await read(0).catch(() => Promise.reject(failure));
      refused = (failure as Error).message;
      return page;
    });
    if (refused !== null) first = { ...first, writable: false, write_refusal: refused };
    if (known !== null && first.etag === known) return { status: "unchanged", etag: known };
    if (first.kind !== "text") return { status: "read", etag: first.etag, view: viewOf(first), modifiedMs: first.modified_ms };
    let text = first.text ?? "";
    let next = first.next_offset;
    let changed = false;
    while (next !== undefined && next < TEXT_CAP_BYTES) {
      const more = await read(next);
      if (more.etag !== first.etag) {
        changed = true;
        break;
      }
      text += more.text ?? "";
      next = more.next_offset;
    }
    if (changed && attempt === 0) continue;
    // `next_offset` is the bytes consumed so far; absent when the read reached the file's end.
    return { status: "read", etag: first.etag, view: viewOf(first, text, next ?? first.size), modifiedMs: first.modified_ms };
  }
}

// ---- roots and paths ----------------------------------------------------------------------------

const slashes = (path: string): string => path.replaceAll("\\", "/").replace(/\/+$/, "");

/** The root and path a quick-open match is read with, or null when it is in none of the session's roots. */
export function locate(roots: readonly FileRoot[], file: SessionFile): { root: number; path: string } | null {
  if (file.directory) return null;
  const folder = slashes(file.folder);
  const root = roots.find((candidate) => slashes(candidate.path) === folder);
  return root ? { root: root.index, path: file.relative } : null;
}

/** The folder's path as people write it, with the file's path under it: what *Copy path* copies. */
export function absolutePath(root: Pick<FileRoot, "path">, path: string): string {
  const base = root.path.replace(/[\\/]+$/, "");
  const windows = base.includes("\\") && !base.includes("/");
  return windows ? `${base}\\${path.replaceAll("/", "\\")}` : `${base}/${path}`;
}

/** The last part of a `/` path, and the folders before it. */
export function splitPath(path: string): { name: string; folder: string } {
  const slash = path.lastIndexOf("/");
  return { name: path.slice(slash + 1), folder: slash >= 0 ? path.slice(0, slash) : "" };
}

// ---- following the session's edits --------------------------------------------------------------

/** The part of a transcript entry that says a file tool finished: structural, so the model's entry type need not be imported. */
export type ToolRow = { kind: string; callId?: string; tool?: string; arguments?: string; ok?: boolean | null };

/** The tools that change a file by a path argument. */
const EDIT_TOOLS = new Set(["write_file", "edit_file"]);

/** The path argument of a finished, successful `write_file` or `edit_file` call; null for anything else. */
export function editedPath(entry: ToolRow): string | null {
  if (entry.kind !== "tool" || entry.ok !== true || !entry.tool || !EDIT_TOOLS.has(entry.tool)) return null;
  const path = argumentPath(entry.arguments ?? "");
  return path !== null && path !== "" ? path : null;
}

/**
 * The `path` (or `file_path`) string of a tool call's arguments. The daemon cuts the arguments it
 * reports at a fixed length, so a large `write_file` arrives as broken JSON: when parsing fails the
 * first such string is read straight from the text.
 */
function argumentPath(text: string): string | null {
  try {
    const args = JSON.parse(text) as { path?: unknown; file_path?: unknown };
    return typeof args.path === "string" ? args.path : typeof args.file_path === "string" ? args.file_path : null;
  } catch {
    const found = /"(?:path|file_path)"\s*:\s*("(?:[^"\\]|\\.)*")/.exec(text);
    if (!found) return null;
    try {
      const value: unknown = JSON.parse(found[1]);
      return typeof value === "string" ? value : null;
    } catch {
      return null;
    }
  }
}

/** The call ids of the finished edits in `entries`, with their paths, in order. */
export function finishedEdits(entries: readonly ToolRow[]): { callId: string; path: string }[] {
  const edits: { callId: string; path: string }[] = [];
  for (const entry of entries) {
    const path = editedPath(entry);
    if (path !== null) edits.push({ callId: entry.callId ?? "", path });
  }
  return edits;
}

/**
 * Whether an edit's `edited` path names the file `path` of `root`: the same path, the same path
 * under the root's folder, or a longer path that ends with it (the model may write a path
 * relative to a parent folder). A match that is wrong costs one read that the etag then skips.
 */
export function namesFile(edited: string, root: FileRoot, path: string): boolean {
  const e = slashes(edited);
  const relative = slashes(path);
  const absolute = slashes(absolutePath(root, path));
  return e === relative || e === absolute || e.endsWith(`/${relative}`) || e.replace(/^\.\//, "") === relative;
}

// ---- quick open ---------------------------------------------------------------------------------

/** What the quick-open field holds: the text to match, and the line (and column) after a trailing `:12` or `:12:3`. */
export function parseQuickOpen(input: string): { query: string; line?: number; column?: number } {
  const found = /^(.*?):(\d{1,7})(?::(\d{1,7}))?$/.exec(input.trim());
  if (!found) return { query: input.trim() };
  const [, query, line, column] = found;
  return { query, line: Number(line), ...(column !== undefined ? { column: Number(column) } : {}) };
}

// ---- positions ----------------------------------------------------------------------------------

/** A 1-based line and column clamped to the document (`lines` lines, `lineLength` characters on that line). */
export function clampPosition(line: number | undefined, column: number | undefined, lines: number, lineLength: (line: number) => number): { line: number; column: number } {
  const wanted = Number.isFinite(line) && (line ?? 0) >= 1 ? Math.floor(line!) : 1;
  const row = Math.min(wanted, Math.max(1, lines));
  const col = Number.isFinite(column) && (column ?? 0) >= 1 ? Math.floor(column!) : 1;
  return { line: row, column: Math.min(col, lineLength(row) + 1) };
}
