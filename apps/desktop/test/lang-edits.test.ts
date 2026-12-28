import assert from "node:assert/strict";
import { test } from "node:test";

import { minimalChange, offeredActions, planEdits, runsOnSave, saveModes, within } from "../src/editor/lang/edits.ts";

const edit = (path: string, harness = false) => ({ path, text: "new", harness_or_secret: harness });

test("the preferred fix is listed first", () => {
  const offered = offeredActions([{ id: "0", title: "a" }, { id: "1", title: "b", preferred: true }, { title: "no id" }, null]);
  assert.deepEqual(offered.map((one) => one.id), ["1", "0"]);
});

test("the open file's edit goes to the buffer and the others to review", () => {
  const plan = planEdits({ held_edits: [edit("C:\\p\\a.rs"), edit("C:\\p\\b.rs"), edit("C:\\p\\.mcp.json", true)], refused: ["no rename"] }, "C:\\p/a.rs");
  assert.equal(plan.buffer, "new");
  assert.equal(plan.review.length, 2);
  assert.deepEqual(plan.refused, ["no rename"]);
});

test("an edit is one replaced range", () => {
  assert.deepEqual(minimalChange("let a = 1;", "let ab = 1;"), { from: 5, to: 5, insert: "b" });
  assert.equal(minimalChange("same", "same"), null);
});

test("saving formats by the user's own setting only", () => {
  const entry = (value: string, source: string) => [{ key: "editor.lang.rust.format_on_save", value, source }];
  assert.deepEqual(saveModes([], "rust"), { format: "off", fix: "off" });
  assert.equal(saveModes(entry("always", "environment"), "rust").format, "off");
  assert.equal(saveModes(entry("explicit", "user"), "rust").format, "explicit");
  assert.equal(runsOnSave("explicit", false), false);
  assert.equal(runsOnSave("explicit", true), true);
  assert.equal(runsOnSave("always", false), true);
});

test("a server that does not answer in time is left", async () => {
  let late = () => false;
  const result = await within(5, (isLate) => {
    late = isLate;
    return new Promise<string>(() => undefined);
  });
  assert.equal(result, null);
  assert.equal(late(), true);
});
