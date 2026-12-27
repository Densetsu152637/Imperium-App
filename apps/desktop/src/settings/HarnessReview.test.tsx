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
