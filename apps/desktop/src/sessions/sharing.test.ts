import { describe, expect, it } from "vitest";

import type { RedactionSpan } from "@imperium/protocol";

import { bundleParams, canKeep, findings, NO_GUARANTEE, toggleKeep } from "./sharing";

const span = (id: string, strength: RedactionSpan["strength"]): RedactionSpan => ({
  id,
  strength,
  class: "secret" as RedactionSpan["class"],
  place: "event 1",
  what: "a token",
  before: "",
  after: "",
});

describe("sharing a session", () => {
  it("gives a certain finding no keep control", () => {
    expect(canKeep(span("a", "certain"))).toBe(false);
    expect(canKeep(span("b", "heuristic"))).toBe(true);
  });

  it("lists each finding once", () => {
    expect(findings([span("a", "certain"), span("a", "certain")])).toHaveLength(1);
  });

  it("toggles what is kept and asks for no memory, names or binary files", () => {
    expect(toggleKeep(toggleKeep([], "b"), "b")).toEqual([]);
    expect(bundleParams("s", ["b"], true)).toMatchObject({ dry_run: true, keep: ["b"], include_memory: false, include_personal: false, include_binary: [] });
    expect(NO_GUARANTEE).toContain("does not mean");
  });
});
