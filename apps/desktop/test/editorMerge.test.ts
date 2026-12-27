import assert from "node:assert/strict";
import { test } from "node:test";

import { merge3 } from "../src/editor/merge3.ts";

const base = "a\nb\nc\nd\ne";

test("edits that do not touch are both kept, in order", () => {
  assert.deepEqual(merge3(base, "A\nb\nc\nd\ne", "a\nb\nc\nd\nE"), { ok: true, text: "A\nb\nc\nd\nE" });
});

test("overlapping edits are reported with their ranges", () => {
  assert.deepEqual(merge3(base, "a\nX\nc\nd\ne", "a\nY\nc\nd\ne"), { ok: false, conflicts: [{ start: 1, end: 2 }] });
});

test("identical changes count once; empty bases, deletions and line endings", () => {
  assert.deepEqual(merge3(base, "a\nX\nc\nd\ne", "a\nX\nc\nd\ne"), { ok: true, text: "a\nX\nc\nd\ne" });
  assert.deepEqual(merge3("", "", "new"), { ok: true, text: "new" });
  assert.deepEqual(merge3(base, base, ""), { ok: true, text: "" });
  assert.deepEqual(merge3(base, base, base.replace(/\n/g, "\r\n")), { ok: true, text: base });
});
