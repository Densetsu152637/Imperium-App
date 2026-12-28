// Microphone capture (src/sessions/capture.ts) and the toggle key mode, with a fake window. Run
// with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  CANNOT_RECORD,
  Recorder,
  TARGET_RATE,
  WORKLET_URL,
  encodeWav,
  microphoneLive,
  onWindowClose,
  registerPlayback,
  resample,
  type CaptureEnv,
} from "../src/sessions/capture.ts";
import { microphoneError, platformOf, pttStep, voiceInput, type PttState } from "../src/sessions/voice.ts";

const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

function fake(options: { refuse?: boolean; addModule?: () => Promise<void> } = {}) {
  let ended: (() => void) | undefined;
  const track = {
    readyState: "live",
    stop() {
      this.readyState = "ended";
    },
    addEventListener(_type: "ended", listener: () => void) {
      ended = listener;
    },
  };
  const node = {
    port: { onmessage: null as ((event: { data: Float32Array }) => void) | null },
    connect() {},
    disconnect() {},
  };
  const env: CaptureEnv = {
    getUserMedia: async () => {
      if (options.refuse) throw new DOMException("no", "NotAllowedError");
      return { getTracks: () => [track] };
    },
    createContext: () => ({
      sampleRate: 48_000,
      destination: {},
      audioWorklet: { addModule: options.addModule ?? (async () => {}) },
      createMediaStreamSource: () => ({ connect() {}, disconnect() {} }),
      close: async () => {},
    }),
    createNode: () => node,
  };
  return { env: () => env, track, node, unplug: () => ended?.() };
}

test("a recording is a 16 kHz mono PCM16 WAV built in memory, and no audio is logged", async (t) => {
  const logged: unknown[] = [];
  for (const level of ["log", "info", "warn", "error", "debug"] as const) {
    t.mock.method(console, level, (...args: unknown[]) => logged.push(args));
  }
  const window = fake();
  const recorder = new Recorder(window.env);
  await recorder.start();
  window.node.port.onmessage?.({ data: new Float32Array(4800).fill(0.5) });
  const audio = await recorder.stop();
  assert.equal(audio.type, "audio/wav");
  const view = new DataView(await audio.arrayBuffer());
  assert.equal(view.getUint32(24, true), TARGET_RATE);
  assert.equal(view.getUint16(22, true), 1);
  assert.equal(view.getUint16(34, true), 16);
  assert.equal(view.getUint32(40, true), 1600 * 2);
  assert.deepEqual(logged, []);
  // The capture code has no way to log or to write a file.
  assert.doesNotMatch(source("../src/sessions/capture.ts"), /console\.|localStorage|indexedDB|writeFile/);
});

test("resampling and encoding keep the level", () => {
  assert.equal(resample(new Float32Array(441).fill(1), 44_100).length, 160);
  assert.equal(resample(new Float32Array(8).fill(1), 8_000)[15], 1);
  assert.equal(new DataView(encodeWav(new Float32Array([2, -2]))).getInt16(44, true), 0x7fff);
});

test("every trigger ends every track, and the indicator follows the tracks", async () => {
  const triggers: Record<string, (recorder: Recorder, window: ReturnType<typeof fake>) => void> = {
    stop: (recorder) => void recorder.stop(),
    cancel: (recorder) => recorder.discard(),
    error: (_recorder, window) => window.unplug(),
    "window close": (recorder) => {
      const page = new EventTarget();
      onWindowClose(page, () => recorder.discard());
      page.dispatchEvent(new Event("pagehide"));
    },
    // The composer's cleanup on a session change calls discard.
    "session switch": (recorder) => recorder.discard(),
  };
  for (const [name, trigger] of Object.entries(triggers)) {
    const window = fake();
    const recorder = new Recorder(window.env);
    assert.equal(microphoneLive.get(), false);
    await recorder.start();
    assert.equal(microphoneLive.get(), true, name);
    trigger(recorder, window);
    assert.equal(window.track.readyState, "ended", name);
    assert.equal(microphoneLive.get(), false, name);
  }
  assert.match(source("../src/panels/composerVoice.ts"), /\}, \[sessionId\]\);/);
  for (const path of ["../src/layout/PanelWindow.tsx", "../src/app/view/Titlebar.tsx"]) {
    assert.match(source(path), /<RecordingIndicator \/>/);
  }
});

test("a failed start and a cancel during the permission prompt leave no live track", async () => {
  const broken = fake({ addModule: () => Promise.reject(new Error("no worklet")) });
  await assert.rejects(new Recorder(broken.env).start(), /no worklet/);
  assert.equal(broken.track.readyState, "ended");
  const slow = fake();
  const recorder = new Recorder(slow.env);
  const starting = recorder.start();
  recorder.discard();
  await starting;
  assert.equal(slow.track.readyState, "ended");
  assert.equal(microphoneLive.get(), false);
});

test("a window without getUserMedia or AudioWorklet says it cannot record", async () => {
  const base = fake().env();
  for (const env of [
    { ...base, getUserMedia: null },
    { ...base, createContext: null },
  ]) {
    await assert.rejects(new Recorder(() => env).start(), { message: CANNOT_RECORD });
  }
});

test("starting a recording stops speech playback at once", async () => {
  let stopped = 0;
  const unregister = registerPlayback(() => (stopped += 1));
  const recorder = new Recorder(fake().env);
  const starting = recorder.start();
  assert.equal(stopped, 1);
  await starting;
  recorder.discard();
  unregister();
});

test("a refusal names the system setting of each operating system", () => {
  const refused = new DOMException("no", "NotAllowedError");
  assert.match(microphoneError(refused, "windows"), /Windows: Settings → Privacy & security → Microphone/);
  assert.match(microphoneError(refused, "macos"), /System Settings → Privacy & Security → Microphone/);
  assert.match(microphoneError(refused, "linux"), /Linux: your desktop's privacy settings/);
  assert.equal(platformOf("Mozilla/5.0 (Windows NT 10.0)"), "windows");
  assert.equal(platformOf("Mozilla/5.0 (Macintosh; Intel Mac OS X)"), "macos");
  assert.equal(platformOf("Mozilla/5.0 (X11; Linux x86_64)"), "linux");
});

test("toggle mode starts on one press, ignores the release and stops on the next", () => {
  const first = pttStep({ phase: "idle" }, { type: "press", at: 0 }, "toggle");
  assert.equal(first.effect, "start");
  assert.equal(pttStep(first.state, { type: "release", at: 1000 }, "toggle").effect, null);
  assert.equal(pttStep(first.state, { type: "press", at: 1000 }, "toggle").effect, "stop-and-transcribe");
  const recording: PttState = { phase: "recording", since: 0 };
  assert.equal(pttStep(recording, { type: "cancel" }, "toggle").effect, "discard");
  assert.equal(pttStep(recording, { type: "stop", at: 120_000 }, "toggle").effect, "stop-and-transcribe");
});

test("the recording settings are read with safe defaults", () => {
  assert.deepEqual(voiceInput([]), { mode: "push", maxSeconds: 120 });
  const entries = [
    { key: "voice.input.mode", value: "toggle" },
    { key: "voice.input.max_seconds", value: 9000 },
  ];
  assert.deepEqual(voiceInput(entries), { mode: "toggle", maxSeconds: 600 });
});

test("the worklet is a same-origin file and the macOS build may use the microphone", () => {
  assert.equal(WORKLET_URL, "/pcm-worklet.js");
  assert.match(source("../public/pcm-worklet.js"), /registerProcessor\("pcm-capture"/);
  assert.match(source("../src-tauri/entitlements.plist"), /com\.apple\.security\.device\.audio-input/);
});
