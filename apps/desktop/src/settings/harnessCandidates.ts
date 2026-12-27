// The words of the harness candidates list (`HarnessCandidates.tsx`).

import type { HarnessCandidate, HarnessScore } from "@imperium/protocol";

export const candidateState = (candidate: Pick<HarnessCandidate, "improved">): string =>
  candidate.improved === undefined ? "Not evaluated" : candidate.improved ? "Improved" : "Not improved";

export const scoreText = (score: HarnessScore | undefined): string =>
  score ? `${score.passed}/${score.cases} passed (${score.low_permille}-${score.high_permille} per mille)` : "-";
