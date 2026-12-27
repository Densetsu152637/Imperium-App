// Docking from the main window (src/app/layout/dockPanel.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import { dockPanel } from "../src/app/layout/dockPanel.ts";

test("a live window is only asked to close; without one the panel is docked at once", async () => {
  for (const [live, forgotten] of [[true, []], [false, ["files"]]] as const) {
    const asked: string[] = [];
    const gone: string[] = [];
    await dockPanel("files", (id) => asked.push(id), async () => live, (id) => gone.push(id));
    assert.deepEqual([asked, gone], [["files"], forgotten]);
  }
});
