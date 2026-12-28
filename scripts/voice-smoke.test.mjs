import assert from "node:assert/strict";
import { test } from "node:test";

import { encodeWav } from "../apps/desktop/src/sessions/capture.ts";
import { overlap, parseWav } from "./voice-smoke.mjs";

test("the WAV the app writes is read back", () => {
  const { samples, rate } = parseWav(new Uint8Array(encodeWav(new Float32Array([0, 0.5, -0.5]), 24_000)));
  assert.equal(rate, 24_000);
  assert.equal(samples.length, 3);
  assert.ok(Math.abs(samples[1] - 0.5) < 0.001);
});

test("the match ignores case and punctuation", () => {
  assert.equal(overlap("The fox jumps.", "the FOX, jumps"), 1);
  assert.equal(overlap("The fox jumps.", "a dog"), 0);
});
