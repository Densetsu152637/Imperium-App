import assert from "node:assert/strict";
import { test } from "node:test";

import { refusedWrite, type WriteRules } from "./fake-write.ts";

const good = { session_id: "s", root: 0, path: "a.txt", base: { hash: "h1", file_id: "a.txt" }, text: "x", encoding: "utf8", bom: false };

const answer = (change: Record<string, unknown>, rules: WriteRules | null = {}) =>
  refusedWrite(
    { ...good, ...change },
    (path) => (path === "new.txt" ? undefined : { hash: "h1", fileId: path, size: 1 }),
    () => rules ?? undefined,
  );

test("the stand-in saves what the daemon saves", () => {
  assert.equal(answer({}), null);
  assert.equal(answer({ encoding: "utf16le", bom: true }), null);
  assert.equal(answer({ path: "new.txt", base: null, create: true }, null), null);
  assert.equal(answer({ confirmed: ["secret"] }, { needs: "secret" }), null);
});

test("the stand-in refuses what the daemon refuses", () => {
  const code = (...args: Parameters<typeof answer>) => answer(...args)?.code;
  for (const change of [
    { encoding: "UTF-8" },
    { encoding: "UTF-16 LE", bom: true },
    { encoding: "utf16le" },
    { base: null },
    { create: true },
    { base: { hash: "h1" } },
    { bom: undefined },
    { confirmed: ["yes"] },
    { path: "../a.txt" },
    { text: "x".repeat(4 * 1_048_576 + 1) },
  ]) {
    assert.equal(code(change), -32602, Object.keys(change).join());
  }
  assert.equal(code({ base: { hash: "h0", file_id: "a.txt" } }), -32011);
  assert.equal(code({ base: { hash: "h1", file_id: "other" } }), -32011);
  assert.equal(code({ path: "new.txt" }), -32011);
  assert.equal(code({ base: null, create: true }), -32011);
  assert.equal(code({}, null), -32005);
  assert.equal(code({}, { refusal: "no" }), -32005);
  assert.deepEqual(answer({}, { needs: "harness" })?.data, { needs: "harness" });
});
