// Microphone capture: an AudioWorklet feeds samples that become 16 kHz mono PCM16 in a WAV built in
// memory. Nothing here writes a file or logs audio. Every track is stopped on stop, cancel, error
// and device loss; callers add window close and session switch.

/** The sample rate every recording is sent at. */
export const TARGET_RATE = 16_000;

/** Where the worklet is served from (`public/`): a same-origin file, never `data:` or `blob:`. */
export const WORKLET_URL = "/pcm-worklet.js";

export const CANNOT_RECORD = "This window cannot record audio. Type the message instead.";

type Track = { stop(): void; addEventListener?(type: "ended", listener: () => void): void };
type Stream = { getTracks(): Track[] };
type Node = { connect(next: unknown): void; disconnect(): void };
type WorkletNode = Node & { port: { onmessage: ((event: { data: Float32Array }) => void) | null } };
type Context = {
  sampleRate: number;
  destination: unknown;
  audioWorklet?: { addModule(url: string): Promise<void> };
  createMediaStreamSource(stream: never): Node;
  close(): Promise<void>;
};

/** What the recorder needs from the window; tests give a fake. */
export type CaptureEnv = {
  getUserMedia: (() => Promise<Stream>) | null;
  createContext: (() => Context) | null;
  createNode: (context: Context) => WorkletNode;
};

export function browserCapture(): CaptureEnv {
  const media = typeof navigator === "undefined" ? undefined : navigator.mediaDevices;
  const supported = typeof AudioContext !== "undefined" && typeof AudioWorkletNode !== "undefined";
  return {
    getUserMedia: media?.getUserMedia ? () => media.getUserMedia({ audio: true }) : null,
    createContext: supported ? () => new AudioContext() as unknown as Context : null,
    createNode: (context) =>
      new AudioWorkletNode(context as unknown as AudioContext, "pcm-capture") as unknown as WorkletNode,
  };
}

// ---- Which recordings are live (the indicator) ----

const live = new Set<object>();
const listeners = new Set<() => void>();

function setLive(owner: object, on: boolean): void {
  const before = live.size;
  if (on) live.add(owner);
  else live.delete(owner);
  if (before !== live.size) listeners.forEach((listener) => listener());
}

/** Whether any microphone track is live in this window (an external store for React). */
export const microphoneLive = {
  get: (): boolean => live.size > 0,
  subscribe: (listener: () => void): (() => void) => {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },
};

/** Ends recordings when the window is closing; returns the function that stops watching. */
export function onWindowClose(target: Pick<EventTarget, "addEventListener" | "removeEventListener">, end: () => void) {
  target.addEventListener("pagehide", end);
  target.addEventListener("beforeunload", end);
  return () => {
    target.removeEventListener("pagehide", end);
    target.removeEventListener("beforeunload", end);
  };
}

// ---- Barge-in ----

const players = new Set<() => void>();

/** Registers a way to stop speech playback; returns the unregister function. */
export function registerPlayback(stop: () => void): () => void {
  players.add(stop);
  return () => players.delete(stop);
}

/** Stops all speech playback at once; starting a recording calls it. */
export function stopPlayback(): void {
  for (const stop of players) {
    try {
      stop();
    } catch {
      // One player that fails must not keep the others playing.
    }
  }
}

// ---- Encoding ----

/** Resamples by averaging (downwards) or interpolating (upwards). */
export function resample(samples: Float32Array, from: number, to: number = TARGET_RATE): Float32Array {
  if (from === to) return samples;
  const ratio = from / to;
  const out = new Float32Array(Math.floor(samples.length / ratio));
  for (let i = 0; i < out.length; i++) {
    const start = i * ratio;
    if (ratio < 1) {
      const low = Math.floor(start);
      const high = Math.min(low + 1, samples.length - 1);
      out[i] = samples[low]! + (samples[high]! - samples[low]!) * (start - low);
      continue;
    }
    const first = Math.floor(start);
    const end = Math.min(samples.length, Math.max(first + 1, Math.floor(start + ratio)));
    let sum = 0;
    for (let j = first; j < end; j++) sum += samples[j]!;
    out[i] = sum / (end - first);
  }
  return out;
}

/** A 16-bit mono PCM WAV of `samples`, at `rate`. */
export function encodeWav(samples: Float32Array, rate: number = TARGET_RATE): ArrayBuffer {
  const buffer = new ArrayBuffer(44 + samples.length * 2);
  const view = new DataView(buffer);
  const text = (at: number, value: string) => {
    for (let i = 0; i < value.length; i++) view.setUint8(at + i, value.charCodeAt(i));
  };
  text(0, "RIFF");
  view.setUint32(4, 36 + samples.length * 2, true);
  text(8, "WAVE");
  text(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true); // PCM
  view.setUint16(22, 1, true); // mono
  view.setUint32(24, rate, true);
  view.setUint32(28, rate * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, samples.length * 2, true);
  samples.forEach((sample, i) => {
    const clamped = Math.max(-1, Math.min(1, sample));
    view.setInt16(44 + i * 2, clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff, true);
  });
  return buffer;
}

// ---- The recorder ----

/** One recording from the default microphone. */
export class Recorder {
  private env: () => CaptureEnv;
  private stream: Stream | null = null;
  private context: Context | null = null;
  private source: Node | null = null;
  private node: WorkletNode | null = null;
  private chunks: Float32Array[] = [];
  // Bumped by every release, so a permission answered after a cancel opens nothing.
  private generation = 0;

  constructor(env: () => CaptureEnv = browserCapture) {
    this.env = env;
  }

  /** Opens the microphone and starts recording; rejects when it cannot. */
  async start(lost?: () => void): Promise<void> {
    const { getUserMedia, createContext, createNode } = this.env();
    if (!getUserMedia || !createContext) throw new Error(CANNOT_RECORD);
    this.release();
    stopPlayback();
    const generation = this.generation;
    const current = () => generation === this.generation;
    const stream = await getUserMedia();
    if (!current()) {
      stream.getTracks().forEach((track) => track.stop());
      return;
    }
    this.stream = stream;
    setLive(this, true);
    try {
      for (const track of stream.getTracks()) {
        track.addEventListener?.("ended", () => {
          if (!current()) return;
          this.release();
          lost?.();
        });
      }
      const context = createContext();
      this.context = context;
      if (!context.audioWorklet) throw new Error(CANNOT_RECORD);
      await context.audioWorklet.addModule(WORKLET_URL);
      if (!current()) return;
      const node = createNode(context);
      this.node = node;
      node.port.onmessage = (event) => {
        if (current()) this.chunks.push(event.data);
      };
      this.source = context.createMediaStreamSource(stream as never);
      this.source.connect(node);
      // The node writes no output, so this plays silence; without it the graph may not be pulled.
      node.connect(context.destination);
    } catch (error) {
      if (current()) this.release();
      throw error;
    }
  }

  /** A WAV of the last `seconds` recorded so far, or null while there is nothing. */
  snapshot(seconds: number): Blob | null {
    const context = this.context;
    if (!context || this.chunks.length === 0) return null;
    const rate = context.sampleRate;
    const wanted = Math.floor(seconds * rate);
    let first = this.chunks.length;
    let length = 0;
    while (first > 0 && length < wanted) length += this.chunks[--first]!.length;
    const joined = new Float32Array(length);
    let at = 0;
    for (let i = first; i < this.chunks.length; i++) {
      joined.set(this.chunks[i]!, at);
      at += this.chunks[i]!.length;
    }
    const last = joined.subarray(Math.max(0, length - wanted));
    return new Blob([encodeWav(resample(last, rate))], { type: "audio/wav" });
  }

  /** Stops recording and returns the audio as a WAV. */
  stop(): Promise<Blob> {
    const context = this.context;
    if (!context || !this.node) {
      this.release();
      return Promise.reject(new Error("Nothing is being recorded."));
    }
    const length = this.chunks.reduce((sum, chunk) => sum + chunk.length, 0);
    const joined = new Float32Array(length);
    let at = 0;
    for (const chunk of this.chunks) {
      joined.set(chunk, at);
      at += chunk.length;
    }
    const rate = context.sampleRate;
    this.release();
    return Promise.resolve(new Blob([encodeWav(resample(joined, rate))], { type: "audio/wav" }));
  }

  /** Stops recording and throws the audio away. */
  discard(): void {
    this.release();
  }

  private release(): void {
    this.generation += 1;
    this.stream?.getTracks().forEach((track) => track.stop());
    if (this.node) this.node.port.onmessage = null;
    this.source?.disconnect();
    this.node?.disconnect();
    void this.context?.close().catch(() => {});
    this.stream = null;
    this.context = null;
    this.source = null;
    this.node = null;
    this.chunks = [];
    setLive(this, false);
  }
}
