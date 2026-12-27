// Speaks `voice.audio` chunks in order: the system's voices for text chunks, an audio element for
// audio ones. Kept in memory only. Stopping (also on barge-in, when a recording starts) is at once.

import type { VoiceAudio } from "@imperium/protocol";
import { registerPlayback } from "./capture.ts";

type Utterance = { voice: unknown; rate: number; onend: (() => void) | null; onerror: (() => void) | null };

/** The parts of the window speech needs; tests give a fake. */
export type SpeechEnv = {
  synthesis: { speak(utterance: never): void; cancel(): void; getVoices(): { name: string }[] } | null;
  utterance: (text: string) => Utterance;
  /** Plays one clip; resolves when it ends. The returned function stops it. */
  play: (dataUrl: string, rate: number, ended: () => void) => () => void;
};

export function browserSpeech(): SpeechEnv {
  return {
    synthesis: typeof speechSynthesis === "undefined" ? null : (speechSynthesis as unknown as SpeechEnv["synthesis"]),
    utterance: (text) => new SpeechSynthesisUtterance(text) as unknown as Utterance,
    play: (dataUrl, rate, ended) => {
      const audio = new Audio(dataUrl);
      audio.playbackRate = rate;
      audio.onended = ended;
      void audio.play().catch(ended);
      return () => audio.pause();
    },
  };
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
  private halt: (() => void) | null = null;
  private generation = 0;
  private speakId: string | null = null;
  private unregister: () => void;
  voice: string;
  rate: number;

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
    const ended = () => {
      if (generation !== this.generation) return;
      this.busy = false;
      this.next();
    };
    if (chunk.audio) {
      const url = `data:${chunk.mime ?? "audio/mpeg"};base64,${chunk.audio}`;
      this.queue.push(() => (this.halt = this.env.play(url, this.rate, ended)));
    } else if (chunk.text && this.env.synthesis) {
      const synthesis = this.env.synthesis;
      const text = chunk.text;
      this.queue.push(() => {
        const utterance = this.env.utterance(text);
        utterance.voice = synthesis.getVoices().find((one) => one.name === this.voice) ?? null;
        utterance.rate = this.rate;
        utterance.onend = ended;
        utterance.onerror = ended;
        synthesis.speak(utterance as never);
        this.halt = () => synthesis.cancel();
      });
    }
    this.next();
  }

  stop(): void {
    this.generation += 1;
    this.queue = [];
    this.busy = false;
    this.speakId = null;
    const halt = this.halt;
    this.halt = null;
    halt?.();
  }

  dispose(): void {
    this.stop();
    this.unregister();
  }

  private next(): void {
    if (this.busy) return;
    const start = this.queue.shift();
    if (!start) return;
    this.busy = true;
    start();
  }
}
