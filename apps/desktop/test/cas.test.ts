import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { CAS_BADGES, casActions, type CasView } from "../src/settings/cas.ts";

const view = (state: CasView["state"], removable = false): CasView => ({ state, removable, reason: null, size: "s", source: "s", folder: "f" });

describe("the maths tool's card", () => {
  it("names every state", () => {
    assert.deepStrictEqual(Object.keys(CAS_BADGES).sort(), ["failed", "not_set_up", "ready", "setting_up", "unavailable"]);
  });

  it("offers Set up before, Try again after a failure and nothing while it runs", () => {
    assert.deepStrictEqual(casActions(view("not_set_up")), { setUp: "Set up", remove: false });
    assert.deepStrictEqual(casActions(view("failed", true)), { setUp: "Try again", remove: true });
    assert.deepStrictEqual(casActions(view("setting_up", true)), { setUp: null, remove: false });
    assert.deepStrictEqual(casActions(view("ready", true)), { setUp: null, remove: true });
    assert.deepStrictEqual(casActions(view("unavailable")), { setUp: null, remove: false });
  });
});
