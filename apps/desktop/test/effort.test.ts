// Whether the effort control is live for a session's model (src/sessions/effort.ts). Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { effortHint, effortToSend, NO_REASONING_HINT, optionsWithSent, reasoningAvailable } from "../src/sessions/effort.ts";

test("a model that reasons enables the effort control", () => {
  assert.equal(reasoningAvailable({ model: "deepseek", reasoning: true }), true);
});

test("a model that does not reason, or no model yet, disables it", () => {
  assert.equal(reasoningAvailable({ model: "plain", reasoning: false }), false);
  assert.equal(reasoningAvailable({ model: null, reasoning: true }), false);
});

test("an effort is never sent for a model that cannot reason", () => {
  assert.equal(effortToSend(false, "medium", "high"), null);
  assert.equal(effortToSend(true, "medium", "high"), "high");
  assert.equal(effortToSend(true, "high", "high"), null);
  assert.equal(effortToSend(true, undefined, "medium"), "medium");
});

test("the tooltip says why the control is greyed out", () => {
  assert.equal(NO_REASONING_HINT, "This model doesn't reason");
});

test("with no model at all the hint says to choose one", () => {
  assert.equal(effortHint(false), "Choose a model first");
  assert.equal(effortHint(true), NO_REASONING_HINT);
});

test("the chosen level names the one the model is really sent", () => {
  const options = [
    { value: "low", label: "Low effort" },
    { value: "medium", label: "Medium effort", description: "The usual balance." },
  ];
  const labels = (sent?: string) => optionsWithSent(options, "medium", sent).map((option) => option.label);
  assert.deepEqual(labels(), ["Low effort", "Medium effort"]);
  assert.deepEqual(labels("high"), ["Low effort", "Medium effort (sent as high)"]);
  assert.deepEqual(labels("default"), ["Low effort", "Medium effort (sent as the model's default)"]);
  assert.match(optionsWithSent(options, "medium", "high")[1]?.description ?? "", /sent high\. The usual balance\.$/);
});

test("a level the model does not use says so, rather than that it does not know it", () => {
  const options = [{ value: "medium", label: "Medium effort", description: "The usual balance." }];
  const described = (sent: string) => optionsWithSent(options, "medium", sent)[0]?.description ?? "";
  assert.equal(
    described("default"),
    "This model does not use this level, so it is sent the model's default. The usual balance.",
  );
  assert.equal(described("high"), "This model does not know this level, so it is sent high. The usual balance.");
});
