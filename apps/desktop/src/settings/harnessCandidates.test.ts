import { describe, expect, it } from "vitest";

import { candidateState, scoreText } from "./harnessCandidates";

describe("harness candidates", () => {
  it("does not call an unevaluated candidate improved or not", () => {
    expect(candidateState({})).toBe("Not evaluated");
    expect(candidateState({ improved: false })).toBe("Not improved");
    expect(scoreText(undefined)).toBe("-");
    expect(scoreText({ passed: 3, cases: 4, low_permille: 300, high_permille: 955 })).toBe("3/4 passed (300-955 per mille)");
  });
});
