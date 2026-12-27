import assert from "node:assert/strict";
import { test } from "node:test";

import { BridgeFailure, describe, toError } from "../src/bridge/errors.ts";

test("a call the app lock stopped is shown with the native side's words", () => {
  const reason = { kind: "locked", message: "the phone was not unlocked, so nothing was done" };
  const error = toError(reason);
  assert.ok(error instanceof BridgeFailure);
  assert.equal(error.kind, "locked");
  assert.equal(describe(reason), "The phone was not unlocked, so nothing was done.");
});
