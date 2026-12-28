// The window's one player: asks the daemon to speak (`voice.speak`), feeds its `voice.audio`
// chunks to the Speaker, and stops both. Also the tracker that finds finished replies to read
// aloud. Kept free of React so node's test runner can import it.

import type { ConfigDescribeResult, SessionEvent, VoiceAudio, VoiceSpeakResult, VoiceTargetResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { microphoneLive, registerPlayback } from "./capture.ts";
import { Speaker, browserSpeech, hasOsVoices, type SpeechEnv } from "./speech.ts";
import { sendWithConsent, type ConsentAsk, type ConsentChoice } from "./voiceConsent.ts";

export type SpeechClient = Pick<DaemonClient, "call" | "onNotification">;

/** What to read: `texts` are the messages, `key` the one whose button started it (null: auto-read). */
/** `personality` previews that personality's voice profile. */
export type SpeechRequest = { key: string | null; texts: readonly string[]; personality?: string };

export type PlayerState = {
  playing: SpeechRequest | null;
  failed: { key: string | null; message: string } | null;
  /** The consent card of the reading `key` started, while it waits for the user's answer. */
  consent?: { key: string | null; ask: ConsentAsk; answer: (choice: ConsentChoice) => void };
};

/** Records the user's answer to the card (`voice.consent_grant`). */
export type GrantConsent = (params: ConsentAsk & { mode: "once" | "always" }) => Promise<unknown>;

export type SpeakSettings = { autoRead: boolean; voice: string; rate: number };

/** `voice.speak.*` as `config.describe` lists them; a rate out of range is clamped. */
export function speakSettings(entries: readonly { key: string; value?: unknown }[]): SpeakSettings {
  const value = (key: string) => entries.find((entry) => entry.key === key)?.value;
  const voice = value("voice.speak.voice");
  const rate = value("voice.speak.rate");
  return {
    autoRead: value("voice.speak.auto_read") === true,
    voice: typeof voice === "string" ? voice : "",
    rate: typeof rate === "number" && Number.isFinite(rate) ? Math.min(2, Math.max(0.5, rate)) : 1,
  };
}

/** The key of one message's speaker button. */
export const messageKey = (event: number | undefined, text: string): string => `${event ?? ""}:${text}`;

/** Whether a message's button should offer to stop. */
export const isReading = (state: PlayerState, key: string, text: string): boolean =>
  state.playing !== null && (state.playing.key === null ? state.playing.texts.includes(text) : state.playing.key === key);

export class Player {
  private env: SpeechEnv;
  private speaker: Speaker;
  private client: SpeechClient | null = null;
  /** The session on screen, whose replies are what gets read. */
  session: string | null = null;
  private grant: GrantConsent | null = null;
  private speakId: string | null = null;
  /** Chunks that arrived before `voice.speak` answered with the job's id. */
  private early: VoiceAudio[] | null = null;
  /** Bumped by every stop, so an answer that arrives late starts nothing. */
  private generation = 0;
  private current: PlayerState = { playing: null, failed: null };
  private listeners = new Set<() => void>();

  constructor(env: SpeechEnv = browserSpeech()) {
    this.env = env;
    this.speaker = new Speaker({}, env);
    this.speaker.onIdle = (error) => {
      const key = this.current.playing?.key ?? null;
      this.speakId = null;
      this.set({ playing: null, failed: error ? { key, message: error } : null });
    };
    registerPlayback(() => this.stop());
  }

  readonly state = (): PlayerState => this.current;

  readonly subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  /** Speaks through `client` from now on; the returned function stops and lets go of it. */
  attach(client: SpeechClient, grant?: GrantConsent): () => void {
    this.client = client;
    this.grant = grant ?? null;
    // Some webviews list their voices only after the first ask.
    this.env.synthesis?.getVoices();
    const off = client.onNotification((notification) => {
      if (notification.method !== "voice.audio") return;
      const chunk = notification.params as VoiceAudio;
      if (this.early) this.early.push(chunk);
      else this.speaker.chunk(chunk);
    });
    return () => {
      off();
      this.stop();
      if (this.client === client) this.client = null;
    };
  }

  /** Lets the audio output start; call it from a user gesture. */
  unlock(): void {
    this.env.audio?.resume();
  }

  /** Stops what is playing, here and in the daemon. */
  stop(): void {
    this.current.consent?.answer(null);
    this.generation += 1;
    this.early = null;
    const speakId = this.speakId;
    this.speakId = null;
    this.speaker.stop();
    if (speakId) this.cancel(speakId);
    if (this.current.playing || this.current.failed) this.set({ playing: null, failed: null });
  }

  /** Reads `request` aloud, in place of whatever was playing. */
  async play(request: SpeechRequest): Promise<void> {
    const client = this.client;
    if (!client || microphoneLive.get()) return;
    this.stop();
    this.unlock();
    const generation = this.generation;
    this.set({ playing: request, failed: null });
    const settings = await this.settings(client).catch(() => speakSettings([]));
    if (generation === this.generation) await this.speak(client, request, settings, true);
  }

  /** Reads a finished reply when `voice.speak.auto_read` is on. A stop, a new message or a
   * recording meanwhile cancels it. */
  async autoRead(texts: readonly string[]): Promise<void> {
    const client = this.client;
    if (!client || texts.length === 0) return;
    const generation = this.generation;
    const settings = await this.settings(client).catch(() => null);
    if (!settings?.autoRead || generation !== this.generation || microphoneLive.get()) return;
    this.stop();
    const request = { key: null, texts };
    this.set({ playing: request, failed: null });
    await this.speak(client, request, settings, false);
  }

  private async settings(client: SpeechClient): Promise<SpeakSettings> {
    return speakSettings((await client.call<ConfigDescribeResult>("config.describe", {})).entries);
  }

  private choose(key: string | null, ask: ConsentAsk): Promise<ConsentChoice> {
    return new Promise((resolve) => {
      const answer = (choice: ConsentChoice) => {
        const { consent: _answered, ...rest } = this.current;
        this.set(rest);
        resolve(choice);
      };
      this.set({ ...this.current, consent: { key, ask, answer } });
    });
  }

  /** `asked`: the user started this reading, so hosted speech may ask for their consent. */
  private async speak(client: SpeechClient, request: SpeechRequest, settings: SpeakSettings, asked: boolean): Promise<void> {
    const generation = this.generation;
    this.speaker.voice = settings.voice;
    this.speaker.rate = settings.rate;
    this.early = [];
    try {
      const job = await sendWithConsent({
        kind: "text",
        visible: asked && (typeof document === "undefined" || document.visibilityState === "visible"),
        send: () =>
          client.call<VoiceSpeakResult>("voice.speak", {
            message_id: request.key ?? "auto",
            text: request.texts.join("\n\n"),
            os_voices: hasOsVoices(this.env),
            ...(request.personality ? { personality: request.personality } : {}),
             ...(this.session && !request.personality ? { session_id: this.session } : {}),
          }),
        target: () => client.call<VoiceTargetResult>("voice.target", { kind: "text" }),
        // A stop while the target was read leaves nothing to ask about.
        choose: (ask) => (generation === this.generation ? this.choose(request.key, ask) : Promise.resolve(null)),
        grant: this.grant ?? ((params) => client.call("voice.consent_grant", params)),
      });
      if (job === null) {
        if (generation === this.generation) this.stop();
        return;
      }
      if (generation !== this.generation) return this.cancel(job.speak_id);
      const early = this.early ?? [];
      this.early = null;
      this.speakId = job.speak_id;
      this.speaker.follow(job.speak_id);
      for (const chunk of early) this.speaker.chunk(chunk);
    } catch (error) {
      if (generation !== this.generation) return;
      this.early = null;
      this.set({ playing: null, failed: { key: request.key, message: error instanceof Error ? error.message : String(error) } });
    }
  }

  private cancel(speakId: string): void {
    void this.client?.call("voice.stop", { speak_id: speakId }).catch(() => undefined);
  }

  private set(state: PlayerState): void {
    this.current = state;
    this.listeners.forEach((listener) => listener());
  }
}

/** The events after which a reply's next words start a new message in the transcript. */
const ENDS_MESSAGE: ReadonlySet<string> = new Set(["tool_started", "tool_finished", "thinking_delta", "steered", "task_spawned"]);

/** Collects the root agent's words from live events only, so loaded history is never auto-read. */
export class AutoRead {
  private turns = new Map<string, string[]>();

  /** The messages of a turn that just finished, when this window saw it start; else null. */
  event(sessionId: string, agentId: string, event: SessionEvent, focused: string | null): string[] | null {
    if (agentId !== "root") return null;
    if (event.type === "turn_started") {
      this.turns.set(sessionId, [""]);
      return null;
    }
    const texts = this.turns.get(sessionId);
    if (!texts) return null;
    if (event.type === "text_delta") texts[texts.length - 1] += event.text;
    else if (ENDS_MESSAGE.has(event.type) && texts.at(-1)) texts.push("");
    else if (event.type === "turn_failed") this.turns.delete(sessionId);
    else if (event.type === "turn_completed") {
      this.turns.delete(sessionId);
      return sessionId === focused ? texts.filter((text) => text.trim() !== "") : null;
    }
    return null;
  }
}

/** This window's player. */
export const player = new Player();
