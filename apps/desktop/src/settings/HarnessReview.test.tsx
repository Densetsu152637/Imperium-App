import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { HarnessEvidenceResult } from "@imperium/protocol";
import { HarnessReview } from "./HarnessReview";

const evidence = {
  candidate: { id: "c", package: "user:consul", kind: "patch", predicted_effect: "shorter" },
  instructions_changed: true,
  behavior_diff: ["changed"],
  source_diff: "<b>not markup</b>",
  digest: "d",
  blocked: [],
} as unknown as HarnessEvidenceResult;

describe("HarnessReview", () => {
  it("shows behavior, then source as text, then evidence", () => {
    const { container } = render(<HarnessReview evidence={evidence} onPromote={vi.fn()} />);
    const text = container.textContent ?? "";
    expect(text.indexOf("Instruction text")).toBeLessThan(text.indexOf("<b>not markup</b>"));
    expect(text.indexOf("<b>not markup</b>")).toBeLessThan(text.indexOf("Predicted"));
  });

  it("does not offer a blocked candidate", () => {
    render(<HarnessReview evidence={{ ...evidence, blocked: ["canary failed"] }} onPromote={vi.fn()} />);
    expect(screen.getByRole("button", { name: "Promote" })).toHaveProperty("disabled", true);
  });
});

describe("HarnessReview of a thought", () => {
  it("shows the diff and the evidence record with model text left inert", () => {
    const thought = {
      ...evidence,
      candidate: { ...evidence.candidate, kind: "thought" },
      behavior_diff: ['tune TONE: "brief" -> "[link](http://x) <img src=x>"'],
      baseline: { passed: 5, cases: 10, low_permille: 200, high_permille: 800 },
      result: { passed: 7, cases: 10, low_permille: 400, high_permille: 900 },
      canary_passed: true,
    } as HarnessEvidenceResult;
    const { container } = render(<HarnessReview evidence={thought} onPromote={vi.fn()} />);
    const text = container.textContent ?? "";
    for (const part of ["(thought)", "[link](http://x) <img src=x>", "5/10 passed", "7/10 passed", "Canary: passed"]) {
      expect(text).toContain(part);
    }
    expect(container.querySelector("a, img")).toBeNull();
  });
});
