import assert from "node:assert/strict";
import { test } from "node:test";

import { buildPrompt, validRate } from "./knob-prompt.mjs";

const listing = {
  knobs: [
    { name: "rounds", kind: "int", first: 1, last: 4 },
    { name: "style", kind: "choice", choices: ["brief", "long"] },
  ],
};

test("the prompt lists the knobs and at most five traces", () => {
  const prompt = buildPrompt(listing, ["it looped"]);
  assert.match(prompt, /"rounds"/);
  assert.match(prompt, /it looped/);
  assert.throws(() => buildPrompt(listing, Array(6).fill("t")));
});

test("the rate counts only replies that fit the schema", () => {
  const reply = (values) => ({ values, hypothesis: "h", predicted_effect: "e" });
  const replies = [
    reply({ rounds: 2 }),
    JSON.stringify(reply({ style: "brief" })),
    reply({ rounds: 9 }),
    reply({ other: 1 }),
    "not json",
  ];
  assert.deepEqual(validRate(listing, replies), { replies: 5, valid: 2, rate: 0.4 });
});
