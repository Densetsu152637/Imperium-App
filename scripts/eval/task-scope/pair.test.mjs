import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { SESSION_CALLS, suite } from "./generate.mjs";
import { MIN_ITEMS, judged, passed, report } from "./pair.mjs";

const arm = (ok, tokens) => ({ passed: ok, figures: { prompt_tokens: tokens, fallbacks: {} } });
const runs = (n) =>
  Array.from({ length: n }, (_, i) => ({ id: `i${i}`, off: arm(true, 10), on: arm(true, 6) }));

test("the committed suite is what the generator writes", () => {
  const committed = JSON.parse(readFileSync(new URL("suite.json", import.meta.url), "utf8"));
  assert.deepEqual(committed, suite());
  assert.ok(committed.items.length >= MIN_ITEMS);
  assert.ok(committed.long.every((session) => session.files.length === SESSION_CALLS));
});

test("the report pairs the arms and states reduction, difference and bound", () => {
  const measured = report(runs(MIN_ITEMS));
  assert.equal(measured.verdict, "measured");
  assert.ok(Math.abs(measured.token_reduction - 0.4) < 1e-9);
  assert.equal(measured.score_difference_points, 0);
  assert.equal(measured.noise_bound_points, 0);
});

test("a short suite or a wide bound is unproven", () => {
  assert.equal(report(runs(MIN_ITEMS - 1)).verdict, "unproven");
  const noisy = runs(MIN_ITEMS).map((run, i) => (i < 10 ? { ...run, on: arm(false, 6) } : run));
  assert.equal(report(noisy).verdict, "unproven");
});

test("an arm that did not run is reported, never counted", () => {
  const measured = report([{ id: "a", off: arm(true, 1), on: null }]);
  assert.equal(measured.verdict, "not run");
  assert.deepEqual(measured.not_run.on, ["a"]);
});

test("answers and targets are judged", () => {
  const item = { expect: "12" };
  const reply = (final_reply) => passed(item, { exit_reason: "completed", final_reply });
  assert.ok(reply("ANSWER 12"));
  assert.ok(!reply("ANSWER 120"));
  const measured = report(runs(MIN_ITEMS));
  assert.equal(judged(measured, { prompt_tokens: 0.7 }).prompt_tokens.met, true);
  assert.equal(judged(measured, { recalls: 1 }).recalls, "not comparable");
  assert.equal(judged({}, { recalls: 1 }).recalls, "not run");
});
