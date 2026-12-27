import assert from "node:assert/strict";
import { test } from "node:test";

import { candidateState, scoreText } from "../src/settings/harnessScores.ts";

test("an unevaluated candidate is not called improved or not", () => {
  assert.equal(candidateState({}), "Not evaluated");
  assert.equal(candidateState({ improved: false }), "Not improved");
  assert.equal(scoreText(undefined), "-");
  assert.equal(scoreText({ passed: 3, cases: 4, low_permille: 300, high_permille: 955 }), "3/4 passed (300-955 per mille)");
});
