import assert from "node:assert/strict";
import { test } from "node:test";

import { closeQuestion } from "../src/editor/unsaved.ts";

test("closing asks only when something would be lost", () => {
  assert.equal(closeQuestion(0, []), null);
  assert.equal(closeQuestion(0, [{ label: "panel-files", count: 0 }]), null);
  assert.equal(closeQuestion(1, [])?.canSave, true);
});

test("a detached window with unsaved or unknown text holds the close, and Save all is not offered", () => {
  assert.equal(closeQuestion(0, [{ label: "panel-files", count: 2 }])?.canSave, false);
  assert.equal(closeQuestion(1, [{ label: "panel-files", count: null }])?.canSave, false);
});
