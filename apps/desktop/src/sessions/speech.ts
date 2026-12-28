// Speaks `voice.audio` chunks in order: the system's voices for text chunks, Web Audio (scheduled
// back to back) for audio ones. Kept in memory only. Stopping (also on barge-in, when a recording starts) is at once.

import type { VoiceAudio } from "@imperium/protocol";
import { registerPlayback } from "./capture.ts";

type Utterance = { voice: unknown; rate: number; pitch?: number; onend: (() => void) | null; onerror: (() => void) | null };

/** A Web Audio output; tests give one with a fake clock. */
export type AudioOutput = {
  /** Starts the output; a webview only allows it from a user gesture. */
  resume: () => void;
  now: () => number;
  decode: (bytes: ArrayBuffer) => Promise<{ duration: number }>;
  /** Plays a decoded clip at `at` on the output's clock; the returned function stops it. */
  start: (clip: { duration: number }, at: number, ended: () => void) => () => void;
};

/** The parts of the window speech needs; tests give a fake. */
export type SpeechEnv = {
  synthesis: { speak(utterance: never): void; cancel(): void; getVoices(): { name: string }[] } | null;
  utterance: (text: string) => Utterance;
  audio: AudioOutput | null;
};

function webAudio(): AudioOutput | null {
  if (typeof AudioContext === "undefined") return null;
  let context: AudioContext | null = null;
  const open = () => (context ??= new AudioContext());
  return {
    resume: () => void open().resume().catch(() => undefined),
    now: () => open().currentTime,
    decode: (bytes) => open().decodeAudioData(bytes),
    start: (clip, at, ended) => {
      const source = open().createBufferSource();
      source.buffer = clip as AudioBuffer;
      source.connect(open().destination);
      source.onended = ended;
      source.start(at);
      return () => {
        source.onended = null;
        source.stop();
      };
    },
  };
}

export function browserSpeech(): SpeechEnv {
  return {
    synthesis: typeof speechSynthesis === "undefined" ? null : (speechSynthesis as unknown as SpeechEnv["synthesis"]),
    utterance: (text) => new SpeechSynthesisUtterance(text) as unknown as Utterance,
    audio: webAudio(),
  };
}

function bytesOf(base64: string): ArrayBuffer {
  const raw = atob(base64);
  const bytes = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) bytes[i] = raw.charCodeAt(i);
  return bytes.buffer;
}

/** Whether `voice.speak` may be told the client has voices of its own. */
export const hasOsVoices = (env: SpeechEnv = browserSpeech()): boolean =>
  env.synthesis !== null && env.synthesis.getVoices().length > 0;

export const NO_VOICES =
  "No system voices found. On Linux, install speech-dispatcher and a voice, then restart Imperium.";

/** One reply being read aloud. */
export class Speaker {
  private env: SpeechEnv;
  private queue: (() => void)[] = [];
  private busy = false;
  private generation = 0;
  private speakId: string | null = null;
  private unregister: () => void;
  /** Audio clips received and not yet played to the end. */
  private clips = new Set<() => void>();
  private waiting = 0;
  private scheduled: Promise<void> = Promise.resolve();
  private nextAt = 0;
  private finished = false;
  private failure: string | undefined;
  voice: string;
  rate: number;
  /** Called once when the job followed has been read to the end, with its error if it had one. */
  onIdle: (error?: string) => void = () => {};

  constructor(options: { voice?: string; rate?: number } = {}, env: SpeechEnv = browserSpeech()) {
    this.env = env;
    this.voice = options.voice ?? "";
    this.rate = Math.min(2, Math.max(0.5, options.rate ?? 1));
    this.unregister = registerPlayback(() => this.stop());
  }

  /** Follows the job `voice.speak` answered with; chunks of any other are ignored. */
  follow(speakId: string): void {
    this.stop();
    this.speakId = speakId;
  }

  chunk(chunk: VoiceAudio): void {
    if (chunk.speak_id !== this.speakId) return;
    const generation = this.generation;
    if (chunk.audio) this.clip(chunk.audio, generation);
    else if (chunk.text && this.env.synthesis) this.say(chunk, chunk.text, this.env.synthesis, generation);
    if (chunk.error) this.failure = chunk.error;
    if (chunk.done) this.finished = true;
    this.settle();
  }

  stop(): void {
    this.generation += 1;
    this.speakId = null;
    this.queue = [];
    this.waiting = 0;
    this.nextAt = 0;
    this.scheduled = Promise.resolve();
    this.finished = false;
    this.failure = undefined;
    const clips = [...this.clips];
    this.clips.clear();
    for (const halt of clips) halt();
    if (this.busy) {
      this.busy = false;
      this.env.synthesis?.cancel();
    }
  }

  dispose(): void {
    this.stop();
    this.unregister();
  }

  /** Decodes at once and schedules in arrival order, each clip where the one before it ends. The
   * engine already synthesized at `voice.speak.rate`, so the clip plays at its own speed. */
  private clip(base64: string, generation: number): void {
    const output = this.env.audio;
    if (!output) return;
    this.waiting += 1;
    const decoded = output.decode(bytesOf(base64)).catch(() => null);
    this.scheduled = this.scheduled.then(async () => {
      const clip = await decoded;
      if (generation !== this.generation) return;
      this.waiting -= 1;
      if (clip) {
        const at = Math.max(output.now(), this.nextAt);
        this.nextAt = at + clip.duration;
        const halt: () => void = output.start(clip, at, () => {
          this.clips.delete(halt);
          if (generation === this.generation) this.settle();
        });
        this.clips.add(halt);
      }
      this.settle();
    });
  }

  /** A personality's voice profile, sent with the sentence, wins over the settings. */
  private say(chunk: VoiceAudio, text: string, synthesis: NonNullable<SpeechEnv["synthesis"]>, generation: number): void {
    const ended = () => {
      if (generation !== this.generation) return;
      this.busy = false;
      this.next();
      this.settle();
    };
    this.queue.push(() => {
      const utterance = this.env.utterance(text);
      const named = (name: string | undefined) => synthesis.getVoices().find((voice) => voice.name === name);
      utterance.voice = named(chunk.voice) ?? named(this.voice) ?? null;
      utterance.rate = chunk.rate_percent ? chunk.rate_percent / 100 : this.rate;
      if (chunk.pitch_percent) utterance.pitch = chunk.pitch_percent / 100;
      utterance.onend = ended;
      utterance.onerror = ended;
      synthesis.speak(utterance as never);
    });
    this.next();
  }

  private settle(): void {
    if (!this.finished || this.busy || this.queue.length > 0 || this.waiting > 0 || this.clips.size > 0) return;
    this.finished = false;
    this.speakId = null;
    this.onIdle(this.failure);
  }

  private next(): void {
    if (this.busy) return;
    const start = this.queue.shift();
    if (!start) return;
    this.busy = true;
    start();
  }
}
