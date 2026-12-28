// The Files panel's rules without a window (src/files/content.ts, menu.ts, openAt.ts and
// layout/closedPanels.ts): the view model of every kind of file, the 4 MiB cap and its pages, the
// markers for bidirectional and zero-width characters, the paths that are copied, which finished
// tool calls reload the open file, and that the panel starts closed. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { LanguageDescription } from "@codemirror/language";
import { languages } from "@codemirror/language-data";
import type { FileContent, FileRoot, FilesReadParams, SessionFile } from "@imperium/protocol";

import {
  absolutePath,
  clampPosition,
  cutNotice,
  editedPath,
  encodingLabel,
  finishedEdits,
  formatBytes,
  HIGHLIGHT_LINE_CHARS,
  HIGHLIGHT_MAX_BYTES,
  locate,
  longestLine,
  MARKED_CHARS,
  markerCounts,
  markerLabel,
  markerNotice,
  namesFile,
  parseQuickOpen,
  PAGE_BYTES,
  readFile,
  splitPath,
  TEXT_CAP_BYTES,
  viewOf,
  visibleName,
  type FileCaller,
} from "../src/files/content.ts";
import { filesMenu } from "../src/files/menu.ts";
import { hasOpenRequest, onOpenRequest, openAt, setOpenAtSession, takeOpenRequest } from "../src/files/openAt.ts";
import { introduceClosed } from "../src/layout/closedPanels.ts";
import { DEFAULT_CLOSED } from "../src/layout/shapes.ts";
import { PANEL_SHORTCUTS, SHORTCUT_ACTIONS } from "../src/settings/shortcuts.ts";

const MIB = 1024 * 1024;
const text = (body: string, extra: Partial<FileContent> = {}): FileContent => ({
  kind: "text",
  size: body.length,
  modified_ms: 1,
  etag: "e1",
  encoding: "utf-8",
  text: body,
  offset: 0,
  ...extra,
});

// ---- the kinds ----------------------------------------------------------------------------------

test("formatBytes and encodingLabel say sizes and encodings the way the panel does", () => {
  assert.equal(formatBytes(1), "1 byte");
  assert.equal(formatBytes(812), "812 bytes");
  assert.equal(formatBytes(1536), "1.5 KiB");
  assert.equal(formatBytes(4 * MIB), "4 MiB");
  assert.equal(encodingLabel("utf-16le"), "UTF-16 LE");
  assert.equal(encodingLabel("utf-16be"), "UTF-16 BE");
  assert.equal(encodingLabel(undefined), "UTF-8");
});

test("a text file is a text view with its lines, encoding and note", () => {
  const view = viewOf(text("a\nb\nc", { note: "1 invalid byte shown as U+FFFD" }));
  assert.ok(view.kind === "text");
  assert.equal(view.lines, 3);
  assert.deepEqual([view.encoding, view.encodingName], ["utf8", "UTF-8"]);
  assert.equal(view.note, "1 invalid byte shown as U+FFFD");
  assert.equal(view.cut, null);
  assert.equal(view.highlight, true);
  assert.equal(viewOf(text("")).kind === "text" && viewOf(text("")).lines, 1);
});

test("a UTF-16 file says so", () => {
  const view = viewOf(text("hi", { encoding: "utf-16le" }));
  assert.ok(view.kind === "text");
  assert.deepEqual([view.encoding, view.encodingName], ["utf16le", "UTF-16 LE"]);
});

test("a binary file is a card with the daemon's reason", () => {
  const view = viewOf({ kind: "binary", size: 2048, modified_ms: 1, etag: "b", offset: 0, note: "The file holds a NUL byte." });
  assert.deepEqual(view, { kind: "binary", size: 2048, reason: "The file holds a NUL byte." });
});

test("an image becomes a data URL; an image the daemon did not send, or in a format it does not draw, does not", () => {
  const png = viewOf({ kind: "image", size: 70, modified_ms: 1, etag: "i", offset: 0, image: { mime: "image/png", data: "iVBORw0KGgo=" } });
  assert.ok(png.kind === "image");
  assert.equal(png.src, "data:image/png;base64,iVBORw0KGgo=");
  const large = viewOf({ kind: "image", size: 11 * MIB, modified_ms: 1, etag: "i", offset: 0, note: "The image is over 10 MiB." });
  assert.ok(large.kind === "image-large");
  assert.equal(large.note, "The image is over 10 MiB.");
  // A hostile daemon cannot make the panel build a data URL that is not an image.
  const svg = viewOf({ kind: "image", size: 9, modified_ms: 1, etag: "i", offset: 0, image: { mime: "image/svg+xml", data: "PHN2Zz4=" } });
  assert.equal(svg.kind, "binary");
  const quote = viewOf({ kind: "image", size: 9, modified_ms: 1, etag: "i", offset: 0, image: { mime: "image/png", data: 'x" onerror="alert(1)' } });
  assert.equal(quote.kind, "binary");
});

test("highlighting is off above 1 MiB and for a line over 10,000 characters", () => {
  const big = viewOf(text("x", { size: HIGHLIGHT_MAX_BYTES + 1 }));
  assert.ok(big.kind === "text");
  assert.equal(big.highlight, false);
  const wide = viewOf(text("x".repeat(HIGHLIGHT_LINE_CHARS + 1)));
  assert.ok(wide.kind === "text");
  assert.equal(wide.highlight, false);
  const edge = viewOf(text("x".repeat(HIGHLIGHT_LINE_CHARS)));
  assert.ok(edge.kind === "text");
  assert.equal(edge.highlight, true);
  assert.equal(longestLine("ab\ncdef\ng"), 4);
});

// ---- the cap ------------------------------------------------------------------------------------

/** A caller serving a file of `size` bytes of ASCII in pages, recording each read's offset. */
function pages(size: number, etags: (read: number) => string = () => "e1"): { caller: FileCaller; offsets: number[] } {
  const offsets: number[] = [];
  const caller: FileCaller = {
    call: (async (method: string, params: FilesReadParams) => {
      assert.equal(method, "files.read");
      const offset = params.offset ?? 0;
      offsets.push(offset);
      const length = Math.min(params.length ?? PAGE_BYTES, size - offset);
      const next = offset + length < size ? offset + length : undefined;
      return text("x".repeat(length), { size, offset, etag: etags(offsets.length), ...(next !== undefined ? { next_offset: next } : {}) });
    }) as FileCaller["call"],
  };
  return { caller, offsets };
}

test("a 5 MiB file loads its first 4 MiB in 1 MiB reads and says so", async () => {
  const { caller, offsets } = pages(5 * MIB);
  const result = await readFile(caller, "s1", 0, "big.txt");
  assert.ok(result.status === "read" && result.view.kind === "text");
  assert.deepEqual(offsets, [0, MIB, 2 * MIB, 3 * MIB]);
  assert.equal(result.view.text.length, TEXT_CAP_BYTES);
  assert.deepEqual(result.view.cut, { shown: TEXT_CAP_BYTES, total: 5 * MIB });
  assert.equal(cutNotice(result.view.cut!), "Showing the first 4 MiB of 5 MiB. The rest is not loaded.");
  assert.equal(result.view.highlight, false);
});

test("a file that fits is read whole, with no cut", async () => {
  const { caller, offsets } = pages(2 * MIB + 5);
  const result = await readFile(caller, "s1", 0, "a.txt");
  assert.ok(result.status === "read" && result.view.kind === "text");
  assert.equal(offsets.length, 3);
  assert.equal(result.view.cut, null);
  assert.equal(result.view.text.length, 2 * MIB + 5);
});

test("a read whose etag is the one on screen stops after the first page", async () => {
  const { caller, offsets } = pages(3 * MIB);
  const result = await readFile(caller, "s1", 0, "a.txt", "e1");
  assert.deepEqual(result, { status: "unchanged", etag: "e1" });
  assert.deepEqual(offsets, [0]);
});

test("a file that changes between pages is read again from the start, once", async () => {
  const { caller, offsets } = pages(2 * MIB, (read) => (read === 2 ? "e2" : read === 1 ? "e1" : "e2"));
  const result = await readFile(caller, "s1", 0, "a.txt");
  assert.ok(result.status === "read");
  assert.equal(result.etag, "e2");
  assert.deepEqual(offsets, [0, MIB, 0, MIB]);
});

test("the first read is the editable one: it names neither offset nor length, and later pages name both", async () => {
  const asked: FilesReadParams[] = [];
  const older = pages(2 * MIB);
  const caller: FileCaller = {
    call: (async (method: Parameters<FileCaller["call"]>[0], params: FilesReadParams) => {
      asked.push(params);
      return older.caller.call<FileContent>(method, params);
    }) as FileCaller["call"],
  };
  await readFile(caller, "s1", 0, "a.txt");
  assert.deepEqual(asked, [
    { session_id: "s1", root: 0, path: "a.txt" },
    { session_id: "s1", root: 0, path: "a.txt", offset: MIB, length: PAGE_BYTES },
  ]);
});

test("a file the daemon gives whole is one read and stays editable", async () => {
  let reads = 0;
  const caller: FileCaller = {
    call: (async () => {
      reads += 1;
      return text("x", { writable: true, hash: "h", file_id: "f" });
    }) as FileCaller["call"],
  };
  const result = await readFile(caller, "s1", 0, "a.txt");
  assert.ok(result.status === "read" && result.view.kind === "text");
  assert.equal(result.view.disk.writable, true);
  assert.equal(reads, 1);
});

test("an image or binary file is one read", async () => {
  const offsets: number[] = [];
  const caller: FileCaller = {
    call: (async (_method: string, params: FilesReadParams) => {
      offsets.push(params.offset ?? 0);
      return { kind: "binary", size: 9, modified_ms: 1, etag: "b", offset: 0 } satisfies FileContent;
    }) as FileCaller["call"],
  };
  const result = await readFile(caller, "s1", 0, "a.bin");
  assert.ok(result.status === "read" && result.view.kind === "binary");
  assert.equal(offsets.length, 1);
});

test("a read that fails reaches the caller", async () => {
  const caller: FileCaller = { call: (async () => Promise.reject(new Error("no such file"))) as FileCaller["call"] };
  await assert.rejects(readFile(caller, "s1", 0, "gone.txt"), /no such file/);
});

// ---- markers ------------------------------------------------------------------------------------

test("bidirectional controls and zero-width characters are counted, named and written out", () => {
  const body = "const a = 1;\u202e // \u2066x\u2069\u200b\u200d\ufeff\nok\u0007";
  assert.deepEqual(markerCounts(body), { bidi: 3, zeroWidth: 3, other: 1 });
  assert.equal(
    markerNotice(markerCounts(body)),
    "This file contains 3 bidirectional control characters and 3 zero-width characters, shown as markers. They can change how code reads without changing what it does.",
  );
  assert.equal(markerNotice(markerCounts("plain\ttext\r\n")), null);
  assert.equal(markerNotice(markerCounts("a\u200eb")), "This file contains 1 bidirectional control character, shown as markers. They can change how code reads without changing what it does.");
  assert.deepEqual(markerLabel(0x202e), { code: "U+202E", name: "Right-to-left override" });
  assert.deepEqual(markerLabel(0x07), { code: "U+0007", name: "Control character" });
  assert.equal(visibleName("evil\u202etxt.exe"), "evil‹U+202E›txt.exe");
});

test("every character the editor draws as a marker is one the notice counts", () => {
  const drawn = [...Array(0x10000).keys()].filter((code) => MARKED_CHARS.test(String.fromCharCode(code)));
  for (const code of [0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067, 0x2068, 0x2069, 0x200b, 0x200c, 0x200d, 0x2060, 0xfeff, 0x061c, 0x200e, 0x200f]) {
    assert.ok(drawn.includes(code), `U+${code.toString(16)} is not drawn`);
  }
  // Line breaks and tabs are never markers: they are the text's shape.
  for (const code of [0x09, 0x0a, 0x0d, 0x20, 0x41]) assert.ok(!drawn.includes(code));
  for (const code of [0x2061, 0x2064, 0x206a, 0x206f, 0x034f, 0xfe00, 0xfe0f, 0x115f, 0x1160, 0x3164, 0xffa0]) assert.ok(drawn.includes(code), `U+${code.toString(16)} is not drawn`);
  for (const code of drawn) assert.equal(Object.values(markerCounts(String.fromCharCode(code))).reduce((sum, n) => sum + n, 0), 1, `U+${code.toString(16)}`);
});

test("tag characters outside the first plane are marked and counted too", () => {
  const tag = String.fromCodePoint(0xe0041);
  assert.equal(markerCounts(`a${tag}b`).zeroWidth, 1);
  assert.deepEqual(markerLabel(0xe0041), { code: "U+E0041", name: "Tag character" });
  assert.equal(visibleName(`name${tag}.txt`), "name‹U+E0041›.txt");
  assert.equal(visibleName("a⁢b"), "a‹U+2062›b");
});

// ---- paths --------------------------------------------------------------------------------------

const ROOTS: FileRoot[] = [
  { index: 0, label: "app", path: "/home/me/app", kind: "worktree" },
  { index: 1, label: "scratch", path: "C:\\Users\\me\\scratch\\", kind: "scratch" },
];
const match = (folder: string, relative: string, directory = false): SessionFile => ({ path: `${folder}/${relative}`, folder, relative, directory });

test("a quick-open match is read from the root of its folder", () => {
  assert.deepEqual(locate(ROOTS, match("/home/me/app", "src/main.rs")), { root: 0, path: "src/main.rs" });
  assert.deepEqual(locate(ROOTS, match("C:/Users/me/scratch", "notes.md")), { root: 1, path: "notes.md" });
  assert.equal(locate(ROOTS, match("/elsewhere", "a.txt")), null);
  assert.equal(locate(ROOTS, match("/home/me/app", "src", true)), null);
});

test("Copy path joins the root's own folder form; Copy relative path is the path as the root knows it", () => {
  assert.equal(absolutePath(ROOTS[0], "src/main.rs"), "/home/me/app/src/main.rs");
  assert.equal(absolutePath(ROOTS[1], "docs/a.md"), "C:\\Users\\me\\scratch\\docs\\a.md");
  assert.deepEqual(splitPath("src/files/a.ts"), { name: "a.ts", folder: "src/files" });
  assert.deepEqual(splitPath("a.ts"), { name: "a.ts", folder: "" });
});

// ---- edits --------------------------------------------------------------------------------------

const tool = (name: string, args: unknown, ok: boolean | null = true) => ({ kind: "tool", callId: `c-${name}`, tool: name, arguments: JSON.stringify(args), ok });

test("a finished write_file or edit_file names its file; nothing else does", () => {
  assert.equal(editedPath(tool("write_file", { path: "src/a.rs", content: "x" })), "src/a.rs");
  assert.equal(editedPath(tool("edit_file", { path: "src/a.rs" })), "src/a.rs");
  assert.equal(editedPath(tool("write_file", { path: "src/a.rs" }, null)), null, "still running");
  assert.equal(editedPath(tool("write_file", { path: "src/a.rs" }, false)), null, "failed");
  assert.equal(editedPath(tool("read_file", { path: "src/a.rs" })), null);
  assert.equal(editedPath({ kind: "tool", tool: "write_file", ok: true, arguments: "{not json" }), null);
  assert.equal(editedPath({ kind: "assistant" }), null);
  assert.equal(editedPath({ kind: "tool", tool: "write_file", ok: true, arguments: '{"path": "src/a \\"b\\".rs", "content": "xx' }), 'src/a "b".rs', "truncated: the path is read from the text");
  assert.equal(editedPath({ kind: "tool", tool: "edit_file", ok: true, arguments: '{"content": "xx", "file_path": "b.rs", "conte' }), "b.rs");
  assert.equal(editedPath({ kind: "tool", tool: "write_file", ok: true, arguments: '{"path": "src/cut' }), null, "cut inside the path");
  assert.equal(editedPath({ kind: "tool", tool: "write_file", ok: true, arguments: "{" + '"content": "' + "x".repeat(9000) }), null);
  assert.deepEqual(finishedEdits([tool("read_file", { path: "x" }), tool("write_file", { path: "a" }), tool("edit_file", { path: "b" })]).map((edit) => edit.path), ["a", "b"]);
});

test("an edit names the open file by its path, its absolute path, or a longer path ending with it", () => {
  const root = ROOTS[0];
  assert.ok(namesFile("src/a.rs", root, "src/a.rs"));
  assert.ok(namesFile("/home/me/app/src/a.rs", root, "src/a.rs"));
  assert.ok(namesFile("./src/a.rs", root, "src/a.rs"));
  assert.ok(namesFile("app/src/a.rs", root, "src/a.rs"));
  assert.ok(!namesFile("src/b.rs", root, "src/a.rs"));
  assert.ok(!namesFile("src/xa.rs", root, "src/a.rs"));
});

// ---- positions ----------------------------------------------------------------------------------

test("a requested line and column are clamped to the document", () => {
  const length = (line: number) => [0, 10, 5, 3][line] ?? 0;
  assert.deepEqual(clampPosition(2, 4, 3, length), { line: 2, column: 4 });
  assert.deepEqual(clampPosition(99, 99, 3, length), { line: 3, column: 4 });
  assert.deepEqual(clampPosition(undefined, undefined, 3, length), { line: 1, column: 1 });
  assert.deepEqual(clampPosition(0, -4, 3, length), { line: 1, column: 1 });
});

test("quick open takes a line and a column after the name", () => {
  assert.deepEqual(parseQuickOpen("main.rs"), { query: "main.rs" });
  assert.deepEqual(parseQuickOpen(" src/main.rs:12 "), { query: "src/main.rs", line: 12 });
  assert.deepEqual(parseQuickOpen("main.rs:12:3"), { query: "main.rs", line: 12, column: 3 });
  assert.deepEqual(parseQuickOpen("a:b"), { query: "a:b" });
  assert.deepEqual(parseQuickOpen(":7"), { query: "", line: 7 });
});

// ---- the entry point ----------------------------------------------------------------------------

test("openAt waits for the panel, tells the app to show it, and is taken once", () => {
  let asked = 0;
  const stop = onOpenRequest(() => (asked += 1));
  assert.equal(hasOpenRequest(), false);
  openAt(1, "src/a.rs", 12, 3);
  assert.equal(asked, 1);
  assert.equal(hasOpenRequest(), true);
  assert.deepEqual(takeOpenRequest(), { root: 1, path: "src/a.rs", line: 12, column: 3 });
  assert.equal(takeOpenRequest(), null);
  openAt(0, "a.txt");
  assert.deepEqual(takeOpenRequest(), { root: 0, path: "a.txt" });
  stop();
  openAt(0, "b.txt");
  assert.equal(asked, 2);
  takeOpenRequest();
});

test("an openAt made with no session open is dropped, not kept for the next session", () => {
  setOpenAtSession(false);
  openAt(0, "a.txt");
  assert.equal(hasOpenRequest(), false);
  setOpenAtSession(true);
  assert.equal(hasOpenRequest(), false);
  openAt(0, "b.txt");
  assert.equal(hasOpenRequest(), true);
  setOpenAtSession(false);
  assert.equal(hasOpenRequest(), false, "forgotten when the session closes");
  setOpenAtSession(true);
});

// ---- the menu and the shortcut ------------------------------------------------------------------

test("the header menu needs an open file, and a text file for search and go to line; Refresh and Show ignored need only the daemon", () => {
  const noop = () => undefined;
  let ignored: boolean | null = null;
  const tree = { showIgnored: false, setShowIgnored: (show: boolean) => void (ignored = show) };
  const base = { find: noop, goToLine: noop, refreshAll: noop, copy: noop, reveal: noop, canReveal: true, onServer: false, connected: true, tree };
  const items = (shown: Parameters<typeof filesMenu>[0]["shown"], file: Parameters<typeof filesMenu>[0]["file"], connected = true) =>
    Object.fromEntries(filesMenu({ ...base, shown, file, connected }).map((item) => [item.label, !item.disabled]));
  assert.deepEqual(items({ kind: "none" }, null), { "Find in file": false, "Go to line": false, Refresh: true, "Show ignored files": true, "Copy path": false, "Copy relative path": false, "Reveal in folder": false });
  const file = { root: ROOTS[0], path: "a.txt", name: "a.txt", folder: "" };
  const image = { kind: "file", view: { kind: "image", size: 1, mime: "image/png", src: "data:", note: null } } as const;
  assert.deepEqual(items(image, file), { "Find in file": false, "Go to line": false, Refresh: true, "Show ignored files": true, "Copy path": true, "Copy relative path": true, "Reveal in folder": true });
  const plain = { kind: "file", view: viewOf(text("a")) } as const;
  assert.deepEqual(items(plain, file), { "Find in file": true, "Go to line": true, Refresh: true, "Show ignored files": true, "Copy path": true, "Copy relative path": true, "Reveal in folder": true });
  // Outside the desktop app (a browser) the item is off and says why.
  const browser = filesMenu({ ...base, canReveal: false, shown: plain, file }).find((item) => item.label === "Reveal in folder");
  assert.equal(browser?.disabled, true);
  assert.equal(browser?.reason, "Only in the desktop app.");
  // A server's file is in no folder of this computer.
  const served = filesMenu({ ...base, onServer: true, shown: plain, file }).find((item) => item.label === "Reveal in folder");
  assert.equal(served?.disabled, true);
  assert.equal(served?.reason, "The file is on the server, not on this computer.");
  assert.equal(items(plain, file, false).Refresh, false, "offline");
  // A disabled item says why in visible text, never only in a native title.
  for (const item of filesMenu({ ...base, shown: { kind: "none" }, file: null, connected: false })) {
    if (item.disabled) assert.ok(item.reason, item.label);
    assert.equal(item.title, undefined);
  }
  // The ignored item turns the listing of ignored files on, and its label says how to turn it off.
  filesMenu({ ...base, shown: { kind: "none" }, file: null }).find((item) => item.label === "Show ignored files")?.onSelect();
  assert.equal(ignored, true);
  const shown = filesMenu({ ...base, tree: { ...tree, showIgnored: true }, shown: { kind: "none" }, file: null });
  assert.ok(shown.some((item) => item.label === "Hide ignored files"));
});

test("Toggle files is a rebindable shortcut for the Files panel", () => {
  assert.equal(PANEL_SHORTCUTS.files, "panel.files.toggle");
  const action = SHORTCUT_ACTIONS.find((candidate) => candidate.id === "panel.files.toggle");
  assert.equal(action?.label, "Toggle files");
});

test("language is found by file name, on demand", async () => {
  const description = LanguageDescription.matchFilename(languages, "main.rs");
  assert.equal(description?.name, "Rust");
  assert.equal(LanguageDescription.matchFilename(languages, "notes.unknownext"), null);
});

// ---- closed by default --------------------------------------------------------------------------

test("the Files panel starts closed, and a layout saved before it existed closes it once", () => {
  assert.deepEqual(DEFAULT_CLOSED, ["files", "terminal"]);
  const saved = { hidden: ["usage"], introduced: [] as string[], overrides: { "env-a": { arrangement: null, hidden: [], modules: {} } } };
  const met = introduceClosed(saved);
  assert.deepEqual(met?.hidden, ["usage", "files", "terminal"]);
  assert.deepEqual(met?.overrides["env-a"].hidden, ["files", "terminal"]);
  assert.deepEqual(met?.introduced, ["files", "terminal"]);
  // Met once: the user's later choice to open it stays.
  assert.equal(introduceClosed({ ...met!, hidden: ["usage"] }), null);
});
