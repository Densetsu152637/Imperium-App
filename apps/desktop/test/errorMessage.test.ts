import assert from "node:assert/strict";
import { test } from "node:test";

import { errorMessage } from "../src/shared/errorMessage.ts";

test("model errors preserve their text and stringify non-Error failures", () => {
  assert.equal(errorMessage(new Error("  first\nsecond  ")), "  first\nsecond  ");
  assert.equal(errorMessage("unavailable"), "unavailable");
  assert.equal(errorMessage(null), "null");
  assert.equal(errorMessage(0), "0");
});
