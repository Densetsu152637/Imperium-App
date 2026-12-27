import assert from "node:assert/strict";
import { describe, it, test } from "node:test";

import type { HandoverState, HandoverStatusResult } from "@imperium/protocol";

import { handoverView, noHandover } from "../src/sessions/handover.ts";

const result = (state: HandoverState, more: Partial<HandoverStatusResult> = {}): HandoverStatusResult => ({
  state,
  computer: "desk",
  unreturned: [],
  ...more,
});
const away = (state: HandoverState) => ({ computer: "desk", state });
const whileAway = ["open_there", "bring_back", "branch_here"];

describe("what a hand-over offers (failures)", () => {
  const offers = (...args: Parameters<typeof handoverView>) => handoverView(...args).offers;

  it("offers no start where the daemon cannot hand a session over", () => {
    assert.deepEqual(offers(null, result("none", { start_unavailable: true })), []);
  });

  it("offers only a start for a session that stayed home, a cancelled attempt included", () => {
    for (const status of [null, result("none"), result("cancelled")]) {
      assert.deepEqual(offers(null, status), ["start"]);
    }
  });

  it("offers to finish an unanswered activation, and never guesses", () => {
    assert.deepEqual(offers(away("receiving"), null), ["finish", ...whileAway]);
  });

  it("keeps the away state while the far side restarts, home is off or the connection is lost", () => {
    for (const state of ["active", "none", "unknown"] as const) {
      const view = handoverView(away(state), null);
      assert.equal(view.headline, "Runs on desk");
      assert.deepEqual(view.offers, whileAway);
    }
  });

  it("offers the way back again after a crash on the way", () => {
    assert.ok(offers(away("frozen"), null).includes("bring_back"));
  });

  it("after the return lists what stays there and asks before erasing it", () => {
    const view = handoverView(null, result("returned", { unreturned: ["a terminal log"] }));
    assert.equal(view.headline, "Copy still on desk");
    assert.deepEqual(view.unreturned, ["a terminal log"]);
    assert.ok(view.offers.includes("erase_copy"));
  });

  it("offers nothing on a closed copy but a new start", () => {
    assert.deepEqual(offers(null, result("closed")), ["start"]);
  });
});

describe("after a restored backup", () => {
  it("shows the question and lets the user wait or branch, once for all", () => {
    const view = handoverView(away("active"), result("active", { question: "desk did not answer" }));
    assert.deepEqual(view.offers, ["keep_branch", "keep_all"]);
    assert.equal(view.question, "desk did not answer");
  });

  it("follows the answer of the other computer", () => {
    assert.ok(handoverView(away("active"), result("active")).offers.includes("bring_back"));
    assert.ok(handoverView(away("frozen"), result("frozen")).offers.includes("bring_back"));
    assert.ok(handoverView(null, result("returned")).offers.includes("start"));
  });
});

test("cleans text from the far side", () => {
  const view = handoverView({ computer: "de\u202esk", state: "active" }, result("active", { unreturned: ["a\u0007b"] }));
  assert.ok(!view.headline?.includes("\u202e"));
  assert.ok(!view.unreturned[0]?.includes("\u0007"));
});

test("recognises a daemon without hand-over", () => {
  assert.equal(noHandover(new Error("-32601: method not found")), true);
  assert.equal(noHandover("the other computer did not answer in time"), false);
});
