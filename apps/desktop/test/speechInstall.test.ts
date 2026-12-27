import assert from "node:assert/strict";
import { test } from "node:test";

import { VOICE_NEEDS_INSTALL, installSize, needsInstall } from "../src/sessions/speechInstall.ts";

test("the daemon's needs-install error is read", () => {
  const data = { name: "whisper-base", source: "https://example", bytes: 2_000_000, model: "whisper-base" };
  assert.deepEqual(needsInstall({ code: VOICE_NEEDS_INSTALL, data }), data);
});

test("other errors are ignored", () => {
  assert.equal(needsInstall(new Error("no")), null);
  assert.equal(needsInstall({ code: -32602, data: { name: "x", source: "y" } }), null);
});

test("an unknown size is said", () => {
  assert.equal(installSize(null), "unknown size");
  assert.equal(installSize(1_500_000), "2 MB");
});
