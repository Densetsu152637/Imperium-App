import assert from "node:assert/strict";
import { test } from "node:test";

import { Recorder, TARGET_RATE, type CaptureEnv } from "../src/sessions/capture.ts";
import { PARTIAL_INTERVAL_MS, startPartials } from "../src/sessions/partials.ts";

type Reply = { resolve: (value: { text: string; partial?: number }) => void; reject: (error: Error) => void };

function harness(elapsedMs = 0) {
  let tick = () => {};
  let interval = 0;
  let stopped = false;
  const sent: number[] = [];
  const replies: Reply[] = [];
  const shown: string[] = [];
  const stop = startPartials({
    snapshot: () => new Blob(["audio"]),
    send: (_audio, sequence) =>
      new Promise((resolve, reject) => {
        sent.push(sequence);
        replies.push({ resolve, reject });
      }),
    show: (text) => shown.push(text),
    elapsedMs: () => elapsedMs,
    every: (run, ms) => {
      tick = run;
      interval = ms;
      return () => {
        stopped = true;
      };
    },
  });
  return { tick: () => tick(), stop, sent, replies, shown, interval: () => interval, stopped: () => stopped };
}

const settle = () => new Promise((resolve) => setImmediate(resolve));

test("a request every 1500 ms, at most one in flight, a failure ignored", async () => {
  const loop = harness();
  assert.equal(loop.interval(), PARTIAL_INTERVAL_MS);
  loop.tick();
  loop.tick();
  assert.deepEqual(loop.sent, [1]);
  loop.replies[0]!.reject(new Error("boom"));
  await settle();
  loop.tick();
  assert.deepEqual(loop.sent, [1, 2]);
  loop.replies[1]!.resolve({ text: " hello ", partial: 2 });
  await settle();
  assert.deepEqual(loop.shown, ["hello"]);
});

test("a reply after the end is dropped, and a long recording is shown with an ellipsis", async () => {
  const loop = harness(25_000);
  loop.tick();
  loop.replies[0]!.resolve({ text: "end of it", partial: 1 });
  await settle();
  loop.tick();
  loop.stop();
  loop.replies[1]!.resolve({ text: "too late", partial: 2 });
  await settle();
  assert.equal(loop.stopped(), true);
  assert.deepEqual(loop.shown, ["… end of it"]);
});

test("a snapshot of a 120 s recording carries only the last 20 s", async () => {
  const node = { port: { onmessage: null as ((event: { data: Float32Array }) => void) | null }, connect() {}, disconnect() {} };
  const env: CaptureEnv = {
    getUserMedia: async () => ({ getTracks: () => [] }),
    createContext: () => ({
      sampleRate: TARGET_RATE,
      destination: null,
      audioWorklet: { addModule: async () => {} },
      createMediaStreamSource: () => ({ connect() {}, disconnect() {} }),
      close: async () => {},
    }),
    createNode: () => node,
  };
  const recorder = new Recorder(() => env);
  await recorder.start();
  assert.equal(recorder.snapshot(20), null);
  for (let second = 0; second < 120; second++) node.port.onmessage!({ data: new Float32Array(TARGET_RATE) });
  assert.equal(recorder.snapshot(20)!.size, 44 + 20 * TARGET_RATE * 2);
  assert.equal((await recorder.stop()).size, 44 + 120 * TARGET_RATE * 2);
});
