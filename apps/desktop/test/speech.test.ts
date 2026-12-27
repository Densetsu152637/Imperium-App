// Reading replies aloud (src/sessions/speech.ts) with a fake speechSynthesis. Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { stopPlayback } from "../src/sessions/capture.ts";
import { Speaker, hasOsVoices, type SpeechEnv } from "../src/sessions/speech.ts";

function fake() {
  const spoken: { text: string; voice: unknown; rate: number; onend: (() => void) | null }[] = [];
  let cancelled = 0;
  const env: SpeechEnv = {
    synthesis: {
      speak: (utterance) => spoken.push(utterance),
      cancel: () => (cancelled += 1),
      getVoices: () => [{ name: "Ada" }],
    },
    utterance: (text) => Object.assign({ voice: null, rate: 1, onend: null, onerror: null }, { text }),
    play: () => () => {},
  };
  return { env, spoken, cancelled: () => cancelled };
}

test("text chunks are spoken in order with the chosen voice and rate, and stop at once", () => {
  const window = fake();
  const speaker = new Speaker({ voice: "Ada", rate: 9 }, window.env);
  speaker.follow("s1");
  speaker.chunk({ speak_id: "s1", seq: 0, text: "One.", done: false });
  speaker.chunk({ speak_id: "other", seq: 0, text: "Not mine.", done: false });
  speaker.chunk({ speak_id: "s1", seq: 1, text: "Two.", done: false });
  assert.deepEqual(window.spoken.map((one) => one.text), ["One."]);
  assert.deepEqual(window.spoken[0]!.voice, { name: "Ada" });
  assert.equal(window.spoken[0]!.rate, 2);
  window.spoken[0]!.onend?.();
  assert.equal(window.spoken.length, 2);
  stopPlayback();
  assert.equal(window.cancelled(), 1);
  speaker.chunk({ speak_id: "s1", seq: 2, text: "Three.", done: false });
  assert.equal(window.spoken.length, 2);
  speaker.dispose();
});

test("a window without voices says so", () => {
  assert.equal(hasOsVoices(fake().env), true);
  assert.equal(hasOsVoices({ ...fake().env, synthesis: null }), false);
});
