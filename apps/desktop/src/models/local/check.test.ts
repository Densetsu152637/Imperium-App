import assert from "node:assert/strict";
import { test } from "node:test";

import { hasModelChecks, headerText, previewText, savedSmoke, smokeText } from "./check.ts";

test("a daemon without models.check gets no control", () => {
  assert.equal(hasModelChecks(undefined), false);
  assert.equal(hasModelChecks({ major: 0, minor: 130 }), false);
  assert.equal(hasModelChecks({ major: 0, minor: 131 }), true);
});

test("a step with no answer is not checked, a failed one says why", () => {
  assert.equal(headerText(null), "not checked");
  assert.equal(smokeText(null), "not checked");
  assert.equal(previewText({ state: "failed", reason: "it does not fit this machine" }), "failed: it does not fit this machine");
});

test("a saved smoke failure keeps its reason", () => {
  const saved = { state: "passed" as const, reason: "smoke test: no call", smoke: { tool_call: false } };
  assert.equal(smokeText(saved), "failed: no call");
});

test("another step's failure is not told as the smoke test's", () => {
  assert.equal(smokeText(savedSmoke({ state: "failed", reason: "it does not fit this machine" }, null)), "not checked");
});
