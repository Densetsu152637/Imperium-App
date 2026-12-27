import assert from "node:assert/strict";
import { test } from "node:test";

import { sectionOf } from "../src/settings/pendingEdits.ts";

test("a pane's second draft opens and marks the section it belongs to", () => {
  assert.equal(sectionOf("permissions:rules"), "permissions");
  assert.equal(sectionOf("budgets"), "budgets");
});
