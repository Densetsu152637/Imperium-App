// The one input sender and the order output is written in (src/terminal/keys.ts, attach.ts), and
// two scans of the sources: only keys.ts names the command that types into a shell, and nothing
// loads the clipboard or image add-on.

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join, relative } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { newStream, replayed, take, type Chunk } from "../src/terminal/attach.ts";
import { INPUT_BYTES, createSender, keyAction } from "../src/terminal/keys.ts";

const desktop = fileURLToPath(new URL("..", import.meta.url));
const sources = (dir: string): string[] =>
  readdirSync(dir, { withFileTypes: true }).flatMap((entry) => (entry.isDirectory() ? sources(join(dir, entry.name)) : [join(dir, entry.name)]));

test("only keys.ts names the command that types", () => {
  const src = join(desktop, "src");
  const naming = sources(src)
    .filter((file) => /terminal_input/.test(readFileSync(file, "utf8")))
    .map((file) => relative(src, file).replaceAll("\\", "/"));
  assert.deepEqual(naming, ["terminal/keys.ts"]);
});

test("no file imports the clipboard or image add-on, and the package does not carry them", () => {
  const addon = /@xterm\/addon-(clipboard|image)/;
  for (const file of [...sources(join(desktop, "src")), join(desktop, "package.json")]) {
    assert.ok(!addon.test(readFileSync(file, "utf8")), file);
  }
});

test("input is sent whole, in pieces and in order", async () => {
  const sent: Buffer[] = [];
  const sender = createSender("http://daemon", "t1", async (_command, args) => {
    // The first call answers last: the next must still wait for it.
    if (sent.length === 0) await new Promise((done) => setTimeout(done, 5));
    sent.push(Buffer.from(String(args.data), "base64"));
    return null;
  });
  const long = "x".repeat(INPUT_BYTES + 1);
  await Promise.all([sender.text(long), sender.text("\u00e9\r"), sender.binary("\u00ff")]);
  assert.deepEqual(
    sent.map((bytes) => bytes.length),
    [INPUT_BYTES, 1, 3, 1],
  );
  assert.equal(Buffer.concat(sent).subarray(0, -1).toString(), `${long}\u00e9\r`);
  assert.equal(sent.at(-1)?.[0], 0xff);
});

test("a refused call is a value, and later input is still sent", async () => {
  const calls: unknown[] = [];
  const sender = createSender("http://daemon", "t1", async (_command, args) => {
    calls.push(args);
    if (calls.length === 1) throw "terminals are off";
    return null;
  });
  assert.deepEqual(await sender.text("a"), { ok: false, error: "terminals are off" });
  assert.deepEqual(await sender.text("b"), { ok: true, value: null });
});

test("every key goes to the shell but copy and paste", () => {
  const key = (name: string, mods: Partial<{ ctrlKey: boolean; metaKey: boolean; altKey: boolean; shiftKey: boolean }> = {}) => ({
    key: name,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    ...mods,
  });
  assert.equal(keyAction(key("F6"), false), "shell");
  assert.equal(keyAction(key("k", { ctrlKey: true }), false), "shell");
  assert.equal(keyAction(key("c", { ctrlKey: true }), false), "shell");
  assert.equal(keyAction(key("C", { ctrlKey: true, shiftKey: true }), false), "copy");
  assert.equal(keyAction(key("V", { ctrlKey: true, shiftKey: true }), false), "paste");
  assert.equal(keyAction(key("c", { metaKey: true }), true), "copy");
  assert.equal(keyAction(key("v", { metaKey: true }), true), "paste");
  assert.equal(keyAction(key("c", { ctrlKey: true }), true), "shell");
});

test("output that arrives before the replay is written once, after it", () => {
  const chunk = (seq: number, text: string): Chunk => ({ seq, bytes: new TextEncoder().encode(text) });
  const early = take(take(newStream(), chunk(0, "ab")).stream, chunk(2, "cdef"));
  assert.deepEqual(early.write, []);
  const after = replayed(early.stream, chunk(0, "abcd"));
  assert.deepEqual(
    after.write.map((bytes) => new TextDecoder().decode(bytes)),
    ["ef"],
  );
  assert.deepEqual(take(after.stream, chunk(4, "ef")).write, []);
  assert.equal(take(after.stream, chunk(6, "g")).stream.next, 7);
});
