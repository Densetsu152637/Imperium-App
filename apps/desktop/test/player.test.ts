// The player (src/sessions/player.ts) with a fake daemon and a Web Audio output on a fake clock.

import assert from "node:assert/strict";
import { test } from "node:test";

import { AutoRead, Player, isReading, messageKey, speakSettings } from "../src/sessions/player.ts";
import type { SpeechClient } from "../src/sessions/player.ts";
import type { SpeechEnv } from "../src/sessions/speech.ts";
import { triggers } from "../src/settings/shortcuts.ts";

function fake(config: Record<string, unknown> = {}) {
  const clock = { now: 0 };
  const starts: { at: number; duration: number; ended: () => void; halted: boolean }[] = [];
  const spoken: { text: string; rate: number }[] = [];
  let cancelled = 0;
  const env: SpeechEnv = {
    synthesis: {
      speak: (utterance) => spoken.push(utterance),
      cancel: () => (cancelled += 1),
      getVoices: () => [{ name: "Ada" }],
    },
    utterance: (text) => Object.assign({ voice: null, rate: 1, onend: null, onerror: null }, { text }),
    audio: {
      resume: () => {},
      now: () => clock.now,
      decode: async (bytes) => ({ duration: bytes.byteLength }),
      start: (clip, at, ended) => {
        const one = { at, duration: clip.duration, ended, halted: false };
        starts.push(one);
        return () => (one.halted = true);
      },
    },
  };
  const calls: [string, unknown][] = [];
  let listener: (notification: { method: string; params: unknown }) => void = () => {};
  let jobs = 0;
  const client = {
    call: async (method: string, params: unknown) => {
      calls.push([method, params]);
      if (method === "config.describe") return { entries: Object.entries(config).map(([key, value]) => ({ key, value })) };
      if (method === "voice.speak") return { speak_id: `s${++jobs}`, engine: "os" };
      return {};
    },
    onNotification: (next: typeof listener) => {
      listener = next;
      return () => {};
    },
  } as unknown as SpeechClient;
  const chunk = (params: object) => listener({ method: "voice.audio", params });
  const stops = () => calls.filter(([method]) => method === "voice.stop").map(([, params]) => params);
  return { env, client, clock, starts, spoken, calls, chunk, stops, cancelled: () => cancelled };
}

const settled = () => new Promise((resolve) => setImmediate(resolve));
/** Base64 of `n` bytes, which the fake decodes to a clip `n` seconds long. */
const clip = (n: number) => Buffer.alloc(n).toString("base64");

test("audio chunks are scheduled back to back and the player is idle after the last", async () => {
  const window = fake();
  const player = new Player(window.env);
  player.attach(window.client);
  await player.play({ key: "a", texts: ["One. Two."] });
  window.clock.now = 10;
  window.chunk({ speak_id: "s1", seq: 0, audio: clip(3), done: false });
  window.chunk({ speak_id: "s1", seq: 1, audio: clip(2), done: false });
  window.chunk({ speak_id: "s1", seq: 2, done: true });
  await settled();
  assert.equal(window.starts.length, 2);
  const [first, second] = window.starts;
  assert.ok(second!.at - (first!.at + first!.duration) <= 0.05);
  first!.ended();
  assert.notEqual(player.state().playing, null);
  second!.ended();
  assert.equal(player.state().playing, null);
});

test("stopping or speaking something else halts the current reply here and in the daemon", async () => {
  const window = fake();
  const player = new Player(window.env);
  player.attach(window.client);
  await player.play({ key: "a", texts: ["One."] });
  window.chunk({ speak_id: "s1", seq: 0, audio: clip(3), done: false });
  await settled();
  await player.play({ key: "b", texts: ["Two."] });
  assert.equal(window.starts[0]!.halted, true);
  assert.deepEqual(window.stops(), [{ speak_id: "s1" }]);
  window.chunk({ speak_id: "s2", seq: 0, text: "Two.", done: false });
  player.stop();
  assert.equal(window.cancelled(), 1);
  assert.equal(player.state().playing, null);
});

test("auto-read is off unless turned on, and a stop while it is starting cancels it", async () => {
  const off = fake();
  const quiet = new Player(off.env);
  quiet.attach(off.client);
  await quiet.autoRead(["Hi."]);
  assert.equal(off.calls.some(([method]) => method === "voice.speak"), false);

  const on = fake({ "voice.speak.auto_read": true, "voice.speak.rate": 1.5 });
  const player = new Player(on.env);
  player.attach(on.client);
  await player.autoRead(["Hi.", "Bye."]);
  assert.equal(isReading(player.state(), messageKey(4, "Bye."), "Bye."), true);
  on.chunk({ speak_id: "s1", seq: 0, text: "Hi.", done: false });
  assert.equal(on.spoken[0]!.rate, 1.5);

  const late = player.autoRead(["Again."]);
  player.stop();
  await late;
  assert.equal(on.calls.filter(([method]) => method === "voice.speak").length, 1);
});

test("only a focused session's live, finished turn is read", () => {
  const tracker = new AutoRead();
  const feed = (session: string, type: string, extra: object = {}) =>
    tracker.event(session, "root", { type, ...extra } as never, "s");
  // Attached mid-turn: the start was never seen live.
  feed("s", "text_delta", { text: "old" });
  assert.equal(feed("s", "turn_completed"), null);
  feed("s", "turn_started", { text: "q" });
  feed("s", "text_delta", { text: "Let me " });
  feed("s", "text_delta", { text: "look." });
  feed("s", "tool_started");
  feed("s", "text_delta", { text: "Done." });
  assert.deepEqual(feed("s", "turn_completed"), ["Let me look.", "Done."]);
  assert.equal(feed("s", "turn_completed"), null);
  feed("other", "turn_started", { text: "q" });
  feed("other", "text_delta", { text: "Hidden." });
  assert.equal(feed("other", "turn_completed"), null);
});

test("the rate is clamped and the stop key matches with Shift held", () => {
  assert.equal(speakSettings([{ key: "voice.speak.rate", value: 9 }]).rate, 2);
  assert.equal(speakSettings([]).autoRead, false);
  const event = { key: ">", ctrlKey: true, metaKey: false, shiftKey: true, altKey: false };
  assert.equal(triggers(event, {}, "voice.stopSpeaking"), true);
});

test("a hosted reading the user started asks for consent, records it and speaks", async () => {
  const window = fake();
  const calls: [string, unknown][] = [];
  let allowed = false;
  const client = {
    ...window.client,
    call: async (method: string, params: unknown) => {
      calls.push([method, params]);
      if (method === "config.describe") return { entries: [] };
      if (method === "voice.target") return { target: "hosted", endpoint: "https://speech.example/v1", host: "speech.example" };
      if (method === "voice.consent_grant") allowed = true;
      if (method === "voice.speak" && !allowed) throw Object.assign(new Error("consent"), { code: -32015 });
      return { speak_id: "s1", engine: "hosted" };
    },
  } as unknown as SpeechClient;
  const player = new Player(window.env);
  player.attach(client);
  const reading = player.play({ key: "a", texts: ["One."] });
  await settled();
  assert.equal(player.state().consent?.ask.kind, "text");
  player.state().consent!.answer("once");
  await reading;
  assert.deepEqual(
    calls.map(([method]) => method),
    ["config.describe", "voice.speak", "voice.target", "voice.consent_grant", "voice.speak"],
  );
  assert.equal(player.state().consent, undefined);
});
