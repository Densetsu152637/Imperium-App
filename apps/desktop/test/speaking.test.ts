// Which start of speech is announced (src/sessions/speaking.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import { speakingStart } from "../src/sessions/speaking.ts";
import { PERSONALITY_PREVIEW, PREVIEW_KEY } from "../src/sessions/voiceOptions.ts";

test("one number per start, none when nothing plays", () => {
  const reply = { key: "1:Hi", texts: ["Hi"] };
  const first = speakingStart(reply);
  assert.notEqual(first, null);
  assert.equal(speakingStart(reply), first);
  assert.equal(speakingStart(null), null);
  assert.notEqual(speakingStart({ ...reply }), first);
  // Auto-read has no key and is announced too.
  assert.notEqual(speakingStart({ key: null, texts: ["Hi"] }), null);
});

test("the Settings previews are announced only by their own region", () => {
  for (const key of [PREVIEW_KEY, PERSONALITY_PREVIEW]) {
    const preview = { key, texts: ["Hello"] };
    assert.equal(speakingStart(preview), null);
    assert.notEqual(speakingStart(preview, key), null);
  }
  assert.equal(speakingStart({ key: "1:Hi", texts: ["Hi"] }, PREVIEW_KEY), null);
});
