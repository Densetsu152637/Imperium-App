#!/usr/bin/env node
// Real Kokoro to real whisper, end to end through a running daemon. Run by hand, never in CI: it
// needs the models on this machine and takes the GPU or many cores, so take the hardware lock first.
//
//   node scripts/voice-smoke.mjs <path-to-daemon.json>
//
// Before it: the daemon runs with voice.speak.engine = "kokoro" (or "auto" with the media sidecar
// set up) and local transcription with a whisper base model. It changes no setting, downloads
// nothing and prints no token.

import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

import { encodeWav, resample } from "../apps/desktop/src/sessions/capture.ts";

export const SENTENCE = "The quick brown fox jumps over the lazy dog.";

/** The words of `text`, lower case, without punctuation. */
export const words = (text) => text.toLowerCase().match(/[a-z']+/g) ?? [];

/** The share of `expected`'s words that `heard` contains. */
export function overlap(expected, heard) {
  const got = new Set(words(heard));
  const wanted = words(expected);
  return wanted.filter((word) => got.has(word)).length / wanted.length;
}

/** A PCM16 or float32 WAV as mono samples and their rate. */
export function parseWav(bytes) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const tag = (at) => String.fromCharCode(...bytes.subarray(at, at + 4));
  if (tag(0) !== "RIFF" || tag(8) !== "WAVE") throw new Error("not a WAV file");
  let format;
  for (let at = 12; at + 8 <= bytes.length; ) {
    const size = view.getUint32(at + 4, true);
    if (tag(at) === "fmt ") {
      format = {
        code: view.getUint16(at + 8, true),
        channels: view.getUint16(at + 10, true),
        rate: view.getUint32(at + 12, true),
        bits: view.getUint16(at + 22, true),
      };
    } else if (tag(at) === "data" && format) {
      const float = format.bits === 32;
      if (!float && format.bits !== 16) throw new Error(`unsupported WAV: ${format.bits} bits`);
      const step = (format.bits / 8) * format.channels;
      const length = Math.floor(Math.min(size, bytes.length - at - 8) / step);
      const samples = new Float32Array(length);
      for (let i = 0; i < length; i++) {
        const from = at + 8 + i * step;
        samples[i] = float ? view.getFloat32(from, true) : view.getInt16(from, true) / 0x8000;
      }
      return { samples, rate: format.rate };
    }
    at += 8 + size + (size % 2);
  }
  throw new Error("the WAV has no data");
}

async function main(path) {
  const endpoint = JSON.parse(readFileSync(path, "utf8"));
  const socket = new WebSocket(endpoint.url, ["imperium.v0", `imperium.token.${endpoint.token}`]);
  const pending = new Map();
  const audio = [];
  let finished;
  const done = new Promise((resolve, reject) => (finished = { resolve, reject }));
  let id = 0;
  const call = (method, params = {}) =>
    new Promise((resolve, reject) => {
      pending.set(++id, { resolve, reject });
      socket.send(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    });
  socket.addEventListener("message", ({ data }) => {
    const message = JSON.parse(data);
    if (message.method === "voice.audio") {
      const chunk = message.params;
      if (chunk.error) finished.reject(new Error(chunk.error));
      if (chunk.audio) audio.push(Buffer.from(chunk.audio, "base64"));
      if (chunk.done) finished.resolve();
      return;
    }
    const waiting = pending.get(message.id);
    pending.delete(message.id);
    if (message.error) waiting?.reject(new Error(message.error.message));
    else waiting?.resolve(message.result);
  });
  await new Promise((resolve, reject) => {
    socket.addEventListener("open", resolve);
    socket.addEventListener("error", () => reject(new Error("cannot connect to the daemon")));
  });
  try {
    await call("system.handshake", { client: { name: "voice-smoke", version: "0" }, protocol: endpoint.protocol });
    const status = await call("voice.status");
    if (!status.model.includes("base")) throw new Error(`the whisper model is ${status.model}, not base`);
    const started = Date.now();
    const job = await call("voice.speak", { message_id: "smoke", text: SENTENCE, os_voices: false });
    if (job.engine !== "kokoro") throw new Error(`the engine is ${job.engine}, not kokoro`);
    await done;
    const spoken = audio.map((clip) => parseWav(new Uint8Array(clip)));
    if (spoken.length !== 1) throw new Error(`expected one clip, got ${spoken.length}`);
    const [{ samples, rate }] = spoken;
    const wav = Buffer.from(encodeWav(resample(samples, rate))).toString("base64");
    const { text } = await call("voice.transcribe", { audio: wav, mime: "audio/wav" });
    const share = overlap(SENTENCE, text);
    console.log(`heard: ${text}\nwords matched: ${Math.round(share * 100)}%, ${Date.now() - started} ms`);
    if (share < 0.8) throw new Error("the transcript does not match what was spoken");
  } finally {
    socket.close();
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (!process.argv[2]) {
    console.error("usage: node scripts/voice-smoke.mjs <path-to-daemon.json>");
    process.exit(2);
  }
  main(process.argv[2]).catch((error) => {
    console.error(`voice smoke failed: ${error.message}`);
    process.exit(1);
  });
}
