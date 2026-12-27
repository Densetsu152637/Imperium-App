import { describe, expect, it } from "vitest";

import { CAS_BADGES, casActions, type CasView } from "./cas";

const view = (state: CasView["state"], removable = false): CasView => ({ state, removable, reason: null, size: "s", source: "s", folder: "f" });

describe("the maths tool's card", () => {
  it("names every state", () => {
    expect(Object.keys(CAS_BADGES).sort()).toEqual(["failed", "not_set_up", "ready", "setting_up", "unavailable"]);
  });

  it("offers Set up before, Try again after a failure and nothing while it runs", () => {
    expect(casActions(view("not_set_up"))).toEqual({ setUp: "Set up", remove: false });
    expect(casActions(view("failed", true))).toEqual({ setUp: "Try again", remove: true });
    expect(casActions(view("setting_up", true))).toEqual({ setUp: null, remove: false });
    expect(casActions(view("ready", true))).toEqual({ setUp: null, remove: true });
    expect(casActions(view("unavailable"))).toEqual({ setUp: null, remove: false });
  });
});
