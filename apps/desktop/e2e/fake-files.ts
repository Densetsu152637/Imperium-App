// The daemon's file methods for the Files panel's browser checks: `files.roots`, `files.read`
// (text in pages, binary and image kinds, an etag that changes with the content), `files.list`
// (the folders the set files imply, ignored paths hidden unless `show_ignored`, and extra entries
// such as links and special files), `files.locate` and `files.stat` (where a path lies once its links
// are followed, and whether a file is there) and `session.files` (quick open). A test sets files with `set`,
// and changes one with `set` again; the reads and listings the app made are in `reads` and `lists`.

import { posix } from "node:path";

import type { FileContent, FileEntry, FileRoot, FilesListParams, FilesListResult, FilesLocateParams, FilesLocateResult, FilesReadParams, FilesStatParams, FilesStatResult, SessionFile, SessionFilesParams, SessionFilesResult, FilesWriteParams } from "@imperium/protocol";

import { type FakeDaemon, INVALID_PARAMS, RpcFailure } from "./fake-daemon.ts";
import { READ_ENCODINGS, refusedWrite } from "./fake-write.ts";

/** A one-pixel PNG. */
export const PIXEL_PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

type Stored =
  | { kind: "text"; text: string; encoding?: string; bom?: boolean; note?: string }
  | { kind: "binary"; size: number; note?: string }
  | { kind: "image"; size: number; mime: string; data: string };

const ROOT: FileRoot = { index: 0, label: "demo", path: "/work/demo", kind: "folder" };

/** The daemon's limits and words (crates/imperium-core/src/files/read.rs). */
const MAX_PAGE = 1_048_576;
const MAX_EDITABLE = 4 * MAX_PAGE;
const PAGED = "a paged read is not an editable one; read the whole file to edit it";
const TOO_LARGE = "the file is over 4 MiB; larger files are shown read-only";

export class FakeFiles {
  readonly roots: FileRoot[] = [ROOT];
  /** Every `files.read` the app made, in order. */
  readonly reads: { path: string; offset: number; etag: string }[] = [];
  /** Every `files.list` the app made, in order. */
  readonly lists: { path: string; showIgnored: boolean }[] = [];
  private readonly files = new Map<string, { stored: Stored; version: number }>();
  /** Paths a `.gitignore` hides: the path itself and everything under it. */
  private readonly ignored = new Set<string>();
  /** Entries that are not set files (links, special files), by the folder that holds them. */
  private readonly extras = new Map<string, FileEntry[]>();
  /** Links, by full path, with the full path each leads to. */
  private readonly links = new Map<string, string>();

  /** How a save treats each file that may be edited; a file without an entry is read-only. */
  readonly editable = new Map<string, { needs?: "secret" | "harness"; refusal?: string; baseline?: string }>();
  /** The session's folder is one nobody has trusted: reads say so, and the panel asks. */
  untrusted = false;
  /** Every `files.write` the app made, in order. */
  readonly writes: FilesWriteParams[] = [];

  constructor(daemon: FakeDaemon) {
    daemon.on("files.write", (params) => this.write(params as FilesWriteParams));
    daemon.on("files.baseline", (params) => {
      const text = this.editable.get((params as { path: string }).path)?.baseline;
      return { source: text === undefined ? "none" : "head", ...(text === undefined ? {} : { text }), agent_changed_this_session: true };
    });
    daemon.on("files.roots", () => ({ roots: this.roots }));
    daemon.on("files.read", (params) => this.read(params as FilesReadParams));
    daemon.on("files.list", (params) => this.list(params as FilesListParams));
    daemon.on("files.locate", (params) => this.locate(params as FilesLocateParams));
    daemon.on("files.stat", (params) => this.stat(params as FilesStatParams));
    daemon.on("session.files", (params) => this.search(params as SessionFilesParams));
  }

  /** Adds a file, or changes one: its etag changes with it. */
  set(path: string, stored: Stored): this {
    const version = (this.files.get(path)?.version ?? 0) + 1;
    this.files.set(path, { stored, version });
    return this;
  }

  /** The text the fake holds for `path`. */
  text(path: string): string | undefined {
    const stored = this.files.get(path)?.stored;
    return stored?.kind === "text" ? stored.text : undefined;
  }

  private write(params: FilesWriteParams): unknown {
    this.writes.push(params);
    const refusal = refusedWrite(
      params,
      (path) => {
        const entry = this.files.get(path);
        if (!entry) return undefined;
        const size = entry.stored.kind === "text" ? entry.stored.text.length : entry.stored.size;
        return { hash: `h${entry.version}`, fileId: path, size };
      },
      (path) => this.editable.get(path),
    );
    if (refusal) return { refusal };
    this.set(params.path, { kind: "text", text: params.text, encoding: READ_ENCODINGS[params.encoding], bom: params.bom });
    const version = this.files.get(params.path)!.version;
    return { hash: `h${version}`, file_id: params.path, size: params.text.length, modified_ms: version };
  }

  /** Marks a path as hidden by a `.gitignore`. */
  ignore(path: string): this {
    this.ignored.add(path);
    return this;
  }

  /** Adds an entry that is not a file the fake reads, such as a link or a FIFO, to `folder`. */
  entry(folder: string, entry: Omit<FileEntry, "size" | "modified_ms">): this {
    this.extras.set(folder, [...(this.extras.get(folder) ?? []), { size: 0, modified_ms: 0, ...entry }]);
    return this;
  }

  /** Makes `path` a link to the full path `target`. */
  link(path: string, target: string): this {
    this.links.set(`${ROOT.path}/${path}`, target);
    return this;
  }

  /** As the daemon places a path: judged by where it leads, links followed, not by its spelling. */
  private locate({ path }: FilesLocateParams): FilesLocateResult {
    const spelled = posix.resolve(ROOT.path, path);
    const resolved = this.links.get(spelled) ?? spelled;
    const inside = (one: string) => one === ROOT.path || one.startsWith(`${ROOT.path}/`);
    if (!inside(spelled) || !inside(resolved)) throw new RpcFailure(INVALID_PARAMS, `"${path}" is not inside any folder of this session`);
    return { root: ROOT.index, path: resolved.slice(ROOT.path.length + 1) };
  }

  private stat({ files }: FilesStatParams): FilesStatResult {
    return {
      files: files.map(({ root, path }) => {
        const entry = this.files.get(path);
        return { root, path, exists: entry !== undefined, ...(entry ? { hash: `h${entry.version}` } : {}) };
      }),
    };
  }

  /** A text file of `size` bytes of numbered lines. */
  setLarge(path: string, size: number): this {
    const line = "log line with some filler text to make it longer\n";
    const text = line.repeat(Math.ceil(size / line.length)).slice(0, size);
    return this.set(path, { kind: "text", text });
  }

  private etag(path: string): string {
    return `${path}#${this.files.get(path)?.version ?? 0}`;
  }

  private read(params: FilesReadParams): FileContent {
    const entry = this.files.get(params.path);
    if (!entry) throw new RpcFailure(INVALID_PARAMS, `no such file: ${params.path}`);
    const { stored } = entry;
    const base = { modified_ms: 1_700_000_000_000 + entry.version, etag: this.etag(params.path), offset: params.offset ?? 0 };
    this.reads.push({ path: params.path, offset: base.offset, etag: base.etag });
    if (stored.kind === "binary") return { kind: "binary", size: stored.size, ...base, ...(stored.note ? { note: stored.note } : {}) };
    if (stored.kind === "image") return { kind: "image", size: stored.size, ...base, image: { mime: stored.mime, data: stored.data } };
    // ASCII and BMP text: a character is a byte for the paging, as the tests that need exact sizes use ASCII.
    // As the daemon: only a read with neither `offset` nor `length` of a file of at most 4 MiB is
    // the editable one, and it is whole. Any other is a page, never writable.
    const paged = params.offset !== undefined || params.length !== undefined;
    const tooLarge = stored.text.length > MAX_EDITABLE;
    const whole = !paged && !tooLarge;
    const length = whole ? stored.text.length : Math.min(params.length ?? MAX_PAGE, MAX_PAGE);
    const end = Math.min(base.offset + length, stored.text.length);
    return {
      kind: "text",
      size: stored.text.length,
      ...base,
      encoding: stored.encoding ?? "utf-8",
      bom: stored.bom ?? stored.encoding?.startsWith("utf-16") === true,
      ...(whole ? this.saveFields(params.path, stored.text, entry.version) : { writable: false, write_refusal: paged ? PAGED : TOO_LARGE }),
      text: stored.text.slice(base.offset, end),
      ...(end < stored.text.length ? { next_offset: end } : {}),
      ...(stored.note ? { note: stored.note } : {}),
      ...(this.untrusted ? { project_trusted: false } : {}),
    };
  }

  private saveFields(path: string, text: string, version: number): Partial<FileContent> {
    const rules = this.editable.get(path);
    if (!rules) return {};
    if (rules.refusal) return { writable: false, write_refusal: rules.refusal };
    return { writable: true, hash: `h${version}`, file_id: path, eol: text.includes("\r\n") ? "crlf" : "lf", ...(rules.needs ? { needs: rules.needs } : {}) };
  }

  private isIgnored(path: string): boolean {
    return [...this.ignored].some((hidden) => path === hidden || path.startsWith(`${hidden}/`));
  }

  private list(params: FilesListParams): FilesListResult {
    const folder = params.path ?? "";
    const show = params.show_ignored === true;
    this.lists.push({ path: folder, showIgnored: show });
    const prefix = folder === "" ? "" : `${folder}/`;
    const found = new Map<string, FileEntry>();
    for (const [path, { stored }] of this.files) {
      if (!path.startsWith(prefix)) continue;
      const rest = path.slice(prefix.length);
      const cut = rest.indexOf("/");
      const name = cut < 0 ? rest : rest.slice(0, cut);
      if (found.has(name)) continue;
      const size = cut >= 0 ? 0 : stored.kind === "text" ? stored.text.length : stored.size;
      found.set(name, { name, kind: cut < 0 ? "file" : "folder", size, modified_ms: 0 });
    }
    for (const extra of this.extras.get(folder) ?? []) found.set(extra.name, extra);
    const entries: FileEntry[] = [];
    for (const one of found.values()) {
      const hidden = this.isIgnored(`${prefix}${one.name}`);
      if (hidden && !show) continue;
      entries.push(hidden ? { ...one, ignored: true } : one);
    }
    if (entries.length === 0 && folder !== "" && ![...this.files.keys()].some((path) => path.startsWith(prefix))) throw new RpcFailure(INVALID_PARAMS, `no such folder: ${folder}`);
    return { entries, truncated: false };
  }

  private search(params: SessionFilesParams): SessionFilesResult {
    const query = params.query.toLowerCase();
    const files: SessionFile[] = [...this.files.keys()]
      .filter((path) => path.toLowerCase().includes(query))
      .slice(0, params.limit ?? 50)
      .map((relative) => ({ path: `${this.roots[0].path}/${relative}`, folder: this.roots[0].path, relative, directory: false }));
    return { files, truncated: false };
  }
}
