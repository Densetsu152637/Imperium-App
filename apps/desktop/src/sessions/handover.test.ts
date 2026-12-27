import { describe, expect, it } from "vitest";

import type { HandoverState, HandoverStatusResult } from "@imperium/protocol";

import { handoverView, noHandover } from "./handover";

const result = (state: HandoverState, more: Partial<HandoverStatusResult> = {}): HandoverStatusResult => ({
  state,
  computer: "desk",
  unreturned: [],
  ...more,
});
const away = (state: HandoverState) => ({ computer: "desk", state });
const whileAway = ["open_there", "bring_back", "branch_here"];

describe("what a hand-over offers (failures)", () => {
  it("offers only a start for a session that stayed home, a cancelled attempt included", () => {
    for (const status of [null, result("none"), result("cancelled")]) {
      expect(handoverView(null, status).offers).toEqual(["start"]);
    }
  });

  it("offers to finish an unanswered activation, and never guesses", () => {
    expect(handoverView(away("receiving"), null).offers).toEqual(["finish", ...whileAway]);
  });

  it("keeps the away state while the far side restarts, home is off or the connection is lost", () => {
    for (const state of ["active", "none", "unknown"] as const) {
      expect(handoverView(away(state), null)).toMatchObject({ headline: "Runs on desk", offers: whileAway });
    }
  });

  it("offers the way back again after a crash on the way", () => {
    expect(handoverView(away("frozen"), null).offers).toContain("bring_back");
  });

  it("after the return lists what stays there and asks before erasing it", () => {
    const view = handoverView(null, result("returned", { unreturned: ["a terminal log"] }));
    expect(view).toMatchObject({ headline: "Copy still on desk", unreturned: ["a terminal log"] });
    expect(view.offers).toContain("erase_copy");
  });

  it("offers nothing on a closed copy but a new start", () => {
    expect(handoverView(null, result("closed")).offers).toEqual(["start"]);
  });
});

describe("after a restored backup", () => {
  it("shows the question and lets the user wait or branch, once for all", () => {
    const view = handoverView(away("active"), result("active", { question: "desk did not answer" }));
    expect(view.offers).toEqual(["keep_branch", "keep_all"]);
    expect(view.question).toBe("desk did not answer");
  });

  it("follows the answer of the other computer", () => {
    expect(handoverView(away("active"), result("active")).offers).toContain("bring_back");
    expect(handoverView(away("frozen"), result("frozen")).offers).toContain("bring_back");
    expect(handoverView(null, result("returned")).offers).toContain("start");
  });
});

it("cleans text from the far side", () => {
  const view = handoverView({ computer: "de\u202esk", state: "active" }, result("active", { unreturned: ["a\u0007b"] }));
  expect(view.headline).not.toContain("\u202e");
  expect(view.unreturned[0]).not.toContain("\u0007");
});

it("recognises a daemon without hand-over", () => {
  expect(noHandover(new Error("-32601: method not found"))).toBe(true);
  expect(noHandover("the other computer did not answer in time")).toBe(false);
});
