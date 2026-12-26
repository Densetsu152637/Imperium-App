import assert from "node:assert/strict";
import { test } from "node:test";

import { railGrowthOffset, restingPanelEdge, wholePanelEdge } from "../src/layout/wholePanelEdge.ts";

test("the resting panel edge moves above a partly shown row and earlier overlapping content", () => {
  assert.equal(wholePanelEdge(52, [{ top: 8, bottom: 24 }, { top: 44, bottom: 64 }, { top: 38, bottom: 46 }]), 38);
});

test("the resting panel edge preserves whole rows and content outside that edge", () => {
  assert.equal(wholePanelEdge(52, [{ top: 24, bottom: 52 }, { top: 52, bottom: 68 }]), 52);
});

test("an oversized bordered wrapper can show a whole line when it leads the panel", () => {
  const firstLine = { top: 16, bottom: 32 };
  const wrappedLine = { top: 34, bottom: 55 };
  const nested = { top: 14, bottom: 69, contents: [firstLine, wrappedLine] };
  const card = { top: 4, bottom: 86, contents: [firstLine, wrappedLine] };
  assert.equal(restingPanelEdge(0, 52, [firstLine, wrappedLine], [card, nested]), 34);
});

test("a short bordered box stays whole or undisplayed when there is useful text above it", () => {
  const earlier = { top: 4, bottom: 20 };
  const inside = { top: 34, bottom: 48 };
  const card = { top: 28, bottom: 56, contents: [inside] };
  assert.equal(restingPanelEdge(0, 52, [earlier, inside], [card]), 28);
  assert.equal(restingPanelEdge(0, 60, [earlier, inside], [card]), 60);
});

test("an atomic control cannot be split by relaxing its bordered wrapper", () => {
  const label = { top: 16, bottom: 32 };
  const control = { top: 40, bottom: 64 };
  const card = { top: 4, bottom: 86, contents: [label, control] };
  assert.equal(restingPanelEdge(0, 52, [label, control], [card]), 40);
  assert.equal(restingPanelEdge(0, 52, [], [{ top: 4, bottom: 86, contents: [] }]), 4);
});

test("an overlapping sibling cannot move the edge through a previously fitted line", () => {
  const line = { top: 20, bottom: 36 };
  const container = { top: 4, bottom: 90, contents: [line] };
  const sibling = { top: 28, bottom: 72, contents: [] };
  assert.equal(restingPanelEdge(0, 60, [line], [container, sibling]), 4);
});

test("the edge can retain a complete item when a lower box loses its fitting descendant", () => {
  const control = { top: 5, bottom: 12 };
  const line = { top: 20, bottom: 36 };
  const first = { top: 1, bottom: 100, contents: [control] };
  const second = { top: 14, bottom: 90, contents: [line] };
  const sibling = { top: 28, bottom: 72, contents: [] };
  assert.equal(restingPanelEdge(0, 60, [control, line], [first, second, sibling]), 14);
});

test("resting edge agrees with a finite reference search regardless of span order", () => {
  const sample = [
    { top: -1, bottom: 1 }, { top: 0, bottom: 2 }, { top: 1, bottom: 2 },
    { top: 1, bottom: 3 }, { top: 2, bottom: 4 }, { top: 3, bottom: 5 }, { top: 0, bottom: 5 },
  ];
  type Span = (typeof sample)[number];
  const pairs = sample.flatMap((span, index) => sample.slice(index).map((other) => [span, other]));
  const crosses = (span: Span, edge: number) => span.top < edge && edge < span.bottom;
  const fits = (span: Span, edge: number) => span.top >= 0 && span.bottom <= edge;

  for (const atoms of pairs) {
    for (const borders of pairs) {
      for (const useful of [atoms, atoms.slice(0, 1), atoms.slice(1), []]) {
        for (const descendants of [useful, useful.slice(0, 1), useful.slice(1), []]) {
          const boxes = borders.map((box) => ({
            ...box,
            contents: descendants.filter((atom) => box.top <= atom.top && atom.bottom <= box.bottom),
          }));
          for (const bottom of [2, 3, 4]) {
            const edges = Array.from({ length: bottom + 2 }, (_, index) => bottom - index);
            const uncut = (edge: number) => atoms.every((atom) => !crosses(atom, edge));
            const strict = edges.find((edge) => uncut(edge) && boxes.every((box) => !crosses(box, edge)))!;
            const usefulEdge = edges.find((edge) => uncut(edge) && useful.some((atom) => fits(atom, edge)) &&
              boxes.every((box) => !crosses(box, edge) || box.contents.some((atom) => fits(atom, edge))));
            const expected = useful.some((atom) => fits(atom, strict)) ? strict : usefulEdge ?? strict;

            const edge = restingPanelEdge(0, bottom, atoms, boxes, useful);
            assert.ok(uncut(edge), "the returned edge must leave every atomic span uncut");
            assert.equal(edge, expected);
            assert.equal(restingPanelEdge(0, bottom, atoms.toReversed(), boxes, useful.toReversed()), edge);
            assert.equal(restingPanelEdge(0, bottom, atoms, boxes.toReversed(), useful), edge);
            assert.equal(restingPanelEdge(0, bottom, atoms.toReversed(), boxes.toReversed(), useful.toReversed()), edge);
          }
        }
      }
    }
  }
});

test("releasing trim covers only newly clipped rail space", () => {
  const rail = { top: 0, bottom: 500 };
  assert.equal(railGrowthOffset(rail, { top: 480, bottom: 540 }, 544), 4);
  assert.equal(railGrowthOffset(rail, { top: 450, bottom: 490 }, 508), 8);
  assert.equal(railGrowthOffset(rail, { top: 4, bottom: 499 }, 529), 4);
  assert.equal(railGrowthOffset(rail, { top: -4, bottom: 490 }, 529), 0);
  assert.equal(railGrowthOffset(rail, { top: 510, bottom: 530 }, 544), 0);
});
