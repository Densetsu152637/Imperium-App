import assert from "node:assert/strict";
import { test } from "node:test";

import { addPaused, dropPaused } from "../src/editor/lang/pausedList.ts";

test("a project is listed once, with its latest reason, until answered", () => {
  const first = addPaused([], { project: "/p", reason: "one" });
  const second = addPaused(first, { project: "/p", reason: "two" });
  assert.deepEqual(second, [{ project: "/p", reason: "two" }]);
  assert.deepEqual(dropPaused(second, "/p"), []);
});
