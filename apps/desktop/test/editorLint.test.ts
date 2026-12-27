import assert from "node:assert/strict";
import { test } from "node:test";

import { EditorState } from "@codemirror/state";

import { fromDaemon, problemsOf } from "../src/editor/lang/builtinChecks.ts";

test("a finding's line and column become offsets inside the document", () => {
  const state = EditorState.create({ doc: "{\n  \"name\": 3\n}" });
  const [problem] = fromDaemon(state.doc, [{ line: 1, column: 10, end_line: 1, end_column: 11, severity: "error", message: "m" }]);
  assert.equal(state.doc.sliceString(problem.from, problem.to), "3");
  const [outside] = fromDaemon(state.doc, [{ line: 99, column: 0, end_line: 99, end_column: 0, severity: "error", message: "m" }]);
  assert.equal(outside.from, state.doc.length);
});

test("a buffer with no checker and no parser has no problems and no error", async () => {
  assert.deepEqual(await problemsOf(EditorState.create({ doc: "{" }), "a.txt", undefined), []);
  const refused = () => Promise.reject(new Error("too large"));
  assert.deepEqual(await problemsOf(EditorState.create({ doc: "x" }), "a.json", refused), []);
});
