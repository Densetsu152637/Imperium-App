// The Voice section of Settings: its rows, the voice picker and Preview (VOICE/T-UI.s).

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import type { VoiceVoicesResult } from "@imperium/protocol";
import { Player } from "../src/sessions/player.ts";
import type { SpeechClient } from "../src/sessions/player.ts";
import type { SpeechEnv } from "../src/sessions/speech.ts";
import { PREVIEW_KEY, PREVIEW_SENTENCE, voicePicker } from "../src/sessions/voiceOptions.ts";
import { groupOf } from "../src/settings/configGroups.ts";

const daemon: VoiceVoicesResult = {
  kokoro_ready: true,
  voices: [{ id: "af_bella", engine: "kokoro", license: "Apache-2.0", attribution: "Kokoro voice af_bella by hexgrad." }],
};
const values = (engine: string, value: string, result: VoiceVoicesResult | null = daemon) => voicePicker(engine, value, result, ["Ada"]).options?.map((option) => option.value);

test("the Voice section holds every voice control once", () => {
  for (const key of ["voice.speak.engine", "voice.speak.voice", "voice.speak.rate", "voice.speak.auto_read", "voice.speak.read_code", "voice.input.mode", "voice.input.key", "voice.language", "voice.partials"]) {
    assert.equal(groupOf(key), "Voice", key);
  }
  assert.equal(groupOf("voice.transcription"), "Speech to text");
});

test("the picker follows the engine and shows the chosen voice's licence", () => {
  assert.deepEqual(values("kokoro", ""), ["", "af_bella"]);
  assert.deepEqual(values("os", ""), ["", "Ada"]);
  assert.deepEqual(values("auto", ""), ["", "af_bella"]);
  assert.deepEqual(values("auto", "", { ...daemon, kokoro_ready: false }), ["", "Ada"]);
  assert.equal(voicePicker("kokoro", "af_bella", daemon, []).attribution, "Kokoro voice af_bella by hexgrad. (Apache-2.0)");
  assert.equal(voicePicker("hosted", "x", daemon, []).options, null);
  assert.equal(voicePicker("piper", "", daemon, []).options, null);
});

test("loading and unknown-voice states stay usable", () => {
  assert.deepEqual(values("kokoro", "", null), [""]);
  assert.deepEqual(values("kokoro", "gone"), ["", "af_bella", "gone"]);
});

test("a change applies to the next utterance without restart", async () => {
  const config: Record<string, unknown> = { "voice.speak.voice": "Ada", "voice.speak.rate": 1 };
  const spoken: { text: string; rate: number }[] = [];
  const env: SpeechEnv = {
    synthesis: { speak: (utterance) => spoken.push(utterance), cancel: () => {}, getVoices: () => [{ name: "Ada" }] },
    utterance: (text) => Object.assign({ voice: null, rate: 1, onend: null, onerror: null }, { text }),
    audio: null,
  };
  let listener: (notification: { method: string; params: unknown }) => void = () => {};
  let jobs = 0;
  const texts: unknown[] = [];
  const client = {
    call: async (method: string, params: { text?: string }) => {
      if (method === "config.describe") return { entries: Object.entries(config).map(([key, value]) => ({ key, value })) };
      if (method !== "voice.speak") return {};
      texts.push(params.text);
      return { speak_id: `s${++jobs}`, engine: "os" };
    },
    onNotification: (next: typeof listener) => {
      listener = next;
      return () => {};
    },
  } as unknown as SpeechClient;
  const player = new Player(env);
  player.attach(client);
  const preview = async () => {
    await player.play({ key: PREVIEW_KEY, texts: [PREVIEW_SENTENCE] });
    listener({ method: "voice.audio", params: { speak_id: `s${jobs}`, seq: 0, text: PREVIEW_SENTENCE, done: false } });
  };
  await preview();
  config["voice.speak.rate"] = 1.5;
  await preview();
  assert.deepEqual(texts, [PREVIEW_SENTENCE, PREVIEW_SENTENCE]);
  assert.deepEqual(spoken.map((utterance) => utterance.rate), [1, 1.5]);
});

test("the voice row uses the keyboard-operable primitives and tokens only", () => {
  const row = readFileSync(new URL("../src/settings/VoiceRow.tsx", import.meta.url), "utf8");
  assert.match(row, /<Select /);
  assert.match(row, /<button type="button"/);
  assert.doesNotMatch(row, /onClick=\{[^}]*\}[^>]*>\s*<\/(div|span)>|<(div|span)[^>]*onClick|style=\{/);
  assert.match(row, /role="alert"/);
  assert.match(row, /Loading…/);
});
