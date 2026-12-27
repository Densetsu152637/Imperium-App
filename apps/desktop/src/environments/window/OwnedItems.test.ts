import { describe, expect, it } from "vitest";

import type { OwnedItem } from "@imperium/protocol";

import { deleteChoices } from "./OwnedItems";

const item = (path: string, fate: OwnedItem["fate"]): OwnedItem => ({
  path,
  kind: "worktree",
  fate,
  ignored_files: false,
});

describe("deleteChoices", () => {
  const items = [item("clean", "removed"), item("dirty", "kept")];

  it("keeps what holds work unless the user says otherwise", () => {
    expect(deleteChoices(items, new Set())).toEqual({ keep: ["dirty"], force: [] });
  });

  it("follows the user's changes", () => {
    expect(deleteChoices(items, new Set(["clean", "dirty"]))).toEqual({ keep: ["clean"], force: ["dirty"] });
  });
});
