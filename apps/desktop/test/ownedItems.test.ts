import assert from "node:assert/strict";
import { describe, it } from "node:test";

import type { OwnedItem } from "@imperium/protocol";

import { deleteChoices } from "../src/environments/window/deleteChoices.ts";

const item = (path: string, fate: OwnedItem["fate"]): OwnedItem => ({
  path,
  kind: "worktree",
  fate,
  ignored_files: false,
});

describe("deleteChoices", () => {
  const items = [item("clean", "removed"), item("dirty", "kept")];

  it("keeps what holds work unless the user says otherwise", () => {
    assert.deepEqual(deleteChoices(items, new Set()), { keep: ["dirty"], force: [] });
  });

  it("follows the user's changes", () => {
    assert.deepEqual(deleteChoices(items, new Set(["clean", "dirty"])), { keep: ["clean"], force: ["dirty"] });
  });
});
