import assert from "node:assert/strict";
import { test } from "node:test";

import { bufferKey, dropBuffer, isDirty, syncBuffer } from "../src/editor/buffers.ts";
import { changedBlock, mustAsk, normalise, readOnlyReason, SAVE_MAX_BYTES, tooLargeToSave, withEndings, writeParams, type Disk } from "../src/editor/save.ts";
import { readFile, viewOf, type FileCaller } from "../src/files/content.ts";

const disk: Disk = { hash: "h1", fileId: "f1", eol: "lf", writable: true };
const file = { sessionId: "s", root: 0, path: "a.txt" };

test("save text keeps each file's line endings; mixed takes the majority", () => {
  assert.equal(withEndings(normalise("a\nb\n"), "lf", undefined), "a\nb\n");
  assert.equal(withEndings(normalise("a\r\nb\r\n"), "crlf", undefined), "a\r\nb\r\n");
  assert.equal(withEndings(normalise("a\r\nb\nc\r\n"), "mixed", "crlf"), "a\r\nb\r\nc\r\n");
  assert.equal(withEndings(normalise("a\r\nb\nc\n"), "mixed", "lf"), "a\nb\nc\n");
  // The final newline is kept, and none is added.
  assert.equal(withEndings("a", "crlf", undefined), "a");
});

test("the base sent is the loaded hash, even after a later read of a dirty buffer", () => {
  const key = bufferKey("s", 0, "a.txt");
  dropBuffer(key);
  const buffer = syncBuffer(key, { text: "one\n", disk, encoding: "utf8" });
  buffer.text = "two\n";
  const later = syncBuffer(key, { text: "other\n", disk: { ...disk, hash: "h2" }, encoding: "utf8" });
  assert.equal(later.text, "two\n");
  assert.ok(isDirty(later));
  assert.deepEqual(writeParams(file, later.text, later.disk, later.base!, later.encoding, undefined).base, { hash: "h1", file_id: "f1" });
  dropBuffer(key);
});

test("a re-render with the read already taken in does not undo a save", () => {
  const key = bufferKey("s", 0, "b.txt");
  const read = { text: "one\n", disk, encoding: "utf8" };
  const buffer = syncBuffer(key, read);
  buffer.text = buffer.saved = "two\n";
  assert.equal(syncBuffer(key, read).text, "two\n");
  dropBuffer(key);
});

test("a buffer over 4 MiB in UTF-8 is refused before sending", () => {
  assert.equal(tooLargeToSave("a".repeat(SAVE_MAX_BYTES)), false);
  assert.equal(tooLargeToSave("a".repeat(SAVE_MAX_BYTES + 1)), true);
  assert.equal(tooLargeToSave("é".repeat(SAVE_MAX_BYTES / 2 + 1)), true);
});

test("read-only reasons: server, capped view, no write permission, missing hash", () => {
  const options = { onServer: false, cut: false };
  assert.equal(readOnlyReason(disk, options), null);
  assert.match(readOnlyReason(disk, { ...options, onServer: true })!, /server/);
  assert.match(readOnlyReason(disk, { ...options, cut: true })!, /start/);
  assert.equal(readOnlyReason({ ...disk, writable: false, refusal: "git's own file" }, options), "git's own file");
  assert.ok(readOnlyReason({ writable: true }, options));
  assert.ok(readOnlyReason({}, options));
});

test("secret files ask once, harness files every time", () => {
  assert.equal(mustAsk(undefined, new Set()), false);
  assert.equal(mustAsk("secret", new Set()), true);
  assert.equal(mustAsk("secret", new Set(["secret"])), false);
  assert.equal(mustAsk("harness", new Set(["harness"])), true);
});

test("the baseline diff shows the changed block", () => {
  assert.deepEqual(changedBlock("a\nb\nc", "a\nB\nc", 1), [
    { kind: "same", text: "a" },
    { kind: "removed", text: "b" },
    { kind: "added", text: "B" },
    { kind: "same", text: "c" },
  ]);
  assert.deepEqual(changedBlock("a", "a"), []);
});

const editable = (encoding: string) =>
  ({ kind: "text", size: 2, modified_ms: 1, etag: "e", offset: 0, text: "hi", encoding, writable: true, hash: "h", file_id: "f" }) as const;

test("a save names the encoding the way files.write takes it, not the way it is shown", () => {
  for (const [read, sent] of [["utf-8", "utf8"], ["utf-16le", "utf16le"], ["utf-16be", "utf16be"]] as const) {
    const view = viewOf(editable(read));
    assert.ok(view.kind === "text");
    const params = writeParams({ sessionId: "s", root: 0, path: "a" }, "hi", view.disk, { hash: "h", file_id: "f" }, view.encoding, undefined);
    assert.equal(params.encoding, sent);
  }
  const unknown = viewOf(editable("koi8-r"));
  assert.ok(unknown.kind === "text");
  assert.deepEqual([unknown.disk.writable, unknown.disk.refusal], [false, "A KOI8-R file cannot be saved here."]);
});

test("a file the whole read refuses is shown from its pages, read-only with that reason", async () => {
  const reason = "the file is on another volume than its folder (a mount point); it is not shown";
  const caller = (pages: boolean, code = -32602): FileCaller => ({
    call: <Result>(_method: string, params?: unknown) => {
      const paged = (params as { offset?: number }).offset !== undefined;
      if (paged && pages) return Promise.resolve({ ...editable("utf-8"), writable: false, write_refusal: "a paged read" } as Result);
      return Promise.reject(Object.assign(new Error(paged ? "no such file" : reason), { code }));
    },
  });
  const result = await readFile(caller(true), "s", 0, "a");
  assert.ok(result.status === "read" && result.view.kind === "text");
  assert.equal(result.view.text, "hi");
  assert.equal(readOnlyReason(result.view.disk, { onServer: false, cut: false }), reason);
  // Refused both ways, or for another kind of failure: the whole read's answer stands.
  await assert.rejects(readFile(caller(false), "s", 0, "a"), { message: reason });
  await assert.rejects(readFile(caller(true, -32005), "s", 0, "a"), { message: reason });
});
