// What a docked panel's ⋯ header menu offers (src/layout/panelMenu.ts). Run with `pnpm test`
// (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { panelMenuEntries } from "../src/layout/panelMenu.ts";
import { restorablePanels } from "../src/layout/closedPanels.ts";

test("the panel's own actions come first, then fold-all, detach and close", () => {
  assert.deepEqual(panelMenuEntries({ own: 2, column: { allCollapsed: false }, canDetach: true, canClose: true }), [
    { kind: "panel", index: 0 },
    { kind: "panel", index: 1 },
    { kind: "fold-all", label: "Collapse all in this column" },
    { kind: "detach", label: "Open in its own window" },
    { kind: "close", label: "Close panel" },
  ]);
});

test("fold-all reads as expand when the whole column is folded, and only on a stack's first panel", () => {
  assert.deepEqual(panelMenuEntries({ own: 0, column: { allCollapsed: true }, canDetach: false, canClose: false }), [
    { kind: "fold-all", label: "Expand all in this column" },
  ]);
  assert.deepEqual(panelMenuEntries({ own: 0, canDetach: true, canClose: false }), [{ kind: "detach", label: "Open in its own window" }]);
});

test("the Move entries sit between fold-all and detach, so dragging has a keyboard alternative", () => {
  assert.deepEqual(panelMenuEntries({ own: 0, column: { allCollapsed: false }, moves: 2, canDetach: true, canClose: true }).map((entry) => entry.kind), [
    "fold-all",
    "move",
    "move",
    "detach",
    "close",
  ]);
});

test("a panel that cannot be folded, detached or closed and adds nothing has no menu", () => {
  assert.deepEqual(panelMenuEntries({ own: 0, canDetach: false, canClose: false }), []);
});

test("the editor offers available hidden built-in and mod panels, but not detached or unknown panels", () => {
  const panels = [
    { id: "files", title: "Files" },
    { id: "mod:clock:tick", title: "Clock" },
    { id: "models", title: "Models" },
  ];
  assert.deepEqual(restorablePanels(panels, ["files", "mod:clock:tick", "missing"], { files: { pinned: false } }), [panels[1]]);
});
