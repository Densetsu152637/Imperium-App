import assert from "node:assert/strict";
import { test } from "node:test";

import { dragOverflowingPanels } from "../src/layout/stackDrag.ts";

test("an overflowing stack's divider grows the panel above it after the next panel reaches its minimum", () => {
  assert.deepEqual(dragOverflowingPanels([192, 92], [92, 92], 10), [202, 92]);
  assert.deepEqual(dragOverflowingPanels([140, 100], [92, 92], 10), [150, 92]);
});

test("an overflowing stack's divider gives room back without shrinking the first panel below its minimum", () => {
  assert.deepEqual(dragOverflowingPanels([100, 92], [92, 92], -10), [92, 100]);
  assert.deepEqual(dragOverflowingPanels([92, 92], [92, 92], -10), [92, 92]);
});
