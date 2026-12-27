// Push-to-talk: hold a key (or the mic button) to record, release to transcribe into the
// composer (`voice.transcribe`); Esc cancels. The state machine and the shortcut matching are
// pure so they can be tested; recording itself is in capture.ts.

import { chordFromEvent, matchesChord, parseChord, pttChord, pttEvent, type PttKey } from "../settings/shortcuts.ts";

export type { PttKey };

/** `push` records while the key is held; `toggle` starts on one press and stops on the next. */
export type PttMode = "push" | "toggle";

export type VoiceInput = { mode: PttMode; maxSeconds: number };

export const DEFAULT_VOICE_INPUT: VoiceInput = { mode: "push", maxSeconds: 120 };

/** `voice.input.*` as `config.describe` lists them, with anything unusable taken as the default. */
export function voiceInput(entries: readonly { key: string; value?: unknown }[]): VoiceInput {
  const value = (key: string) => entries.find((entry) => entry.key === key)?.value;
  const seconds = value("voice.input.max_seconds");
  return {
    mode: value("voice.input.mode") === "toggle" ? "toggle" : "push",
    maxSeconds:
      typeof seconds === "number" && seconds >= 1 ? Math.min(600, Math.floor(seconds)) : DEFAULT_VOICE_INPUT.maxSeconds,
  };
}

export type PttState =
  | { phase: "idle" }
  | { phase: "recording"; since: number }
  | { phase: "transcribing" }
  | { phase: "error"; message: string };

export type PttEvent =
  | { type: "press"; at: number }
  | { type: "release"; at: number }
  /** The mic button or the time limit ends the recording, in either mode. */
  | { type: "stop"; at: number }
  | { type: "cancel" }
  | { type: "done" }
  | { type: "failed"; message: string }
  | { type: "dismiss" };

/** What the recorder should do after a transition. */
export type PttEffect = "start" | "stop-and-transcribe" | "discard" | null;

/** Recordings shorter than this are taken as a slip and discarded. */
export const MIN_RECORDING_MS = 300;

export function pttStep(
  state: PttState,
  event: PttEvent,
  mode: PttMode = "push",
): { state: PttState; effect: PttEffect } {
  // In toggle mode a second press ends the recording and letting go of the key means nothing.
  if (mode === "toggle") {
    if (event.type === "release") return { state, effect: null };
    if (event.type === "press" && state.phase === "recording") return pttStep(state, { type: "stop", at: event.at });
  }
  switch (event.type) {
    case "press":
      // Pressing again while transcribing does nothing; after an error it starts over.
      if (state.phase === "idle" || state.phase === "error") {
        return { state: { phase: "recording", since: event.at }, effect: "start" };
      }
      return { state, effect: null };
    case "release":
    case "stop":
      if (state.phase !== "recording") return { state, effect: null };
      if (event.at - state.since < MIN_RECORDING_MS) return { state: { phase: "idle" }, effect: "discard" };
      return { state: { phase: "transcribing" }, effect: "stop-and-transcribe" };
    case "cancel":
      if (state.phase === "recording") return { state: { phase: "idle" }, effect: "discard" };
      if (state.phase === "error") return { state: { phase: "idle" }, effect: null };
      return { state, effect: null };
    case "done":
      return { state: state.phase === "transcribing" ? { phase: "idle" } : state, effect: null };
    case "failed":
      return { state: { phase: "error", message: event.message }, effect: state.phase === "recording" ? "discard" : null };
    case "dismiss":
      return { state: state.phase === "error" ? { phase: "idle" } : state, effect: null };
  }
}

type KeyLike = Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "metaKey" | "altKey" | "shiftKey">;

/** Whether a keydown starts push-to-talk under `shortcut` (Ctrl also matches Cmd on macOS). */
export function isPttPress(event: KeyLike, shortcut: PttKey): boolean {
  const chord = pttChord(shortcut);
  return chord !== null && matchesChord(pttEvent(event), chord);
}

/** Whether a keyup ends push-to-talk: letting go of the key or of one of its modifiers. */
export function isPttRelease(event: KeyLike, shortcut: PttKey): boolean {
  const text = pttChord(shortcut);
  const chord = text === null ? null : parseChord(text);
  if (!chord) return false;
  if (chord.mod && (event.key === "Control" || event.key === "Meta")) return true;
  if (chord.alt && event.key === "Alt") return true;
  if (chord.shift && event.key === "Shift") return true;
  // The key alone: a modifier may already be up, so the event's flags are left out.
  const released = chordFromEvent({ ...pttEvent(event), ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, getModifierState: undefined });
  return released !== null && parseChord(released)?.key === chord.key;
}

/** The composer's text with `spoken` inserted at the caret, separated by spaces as needed. */
export function insertTranscript(draft: string, caret: number, spoken: string): { text: string; caret: number } {
  const words = spoken.trim();
  if (!words) return { text: draft, caret };
  const at = Math.max(0, Math.min(caret, draft.length));
  const before = draft.slice(0, at);
  const after = draft.slice(at);
  const lead = before && !/\s$/.test(before) ? " " : "";
  const trail = after && !/^\s/.test(after) ? " " : "";
  const inserted = `${lead}${words}${trail}`;
  return { text: before + inserted + after, caret: at + inserted.length };
}

export function formatElapsed(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

export type Platform = "windows" | "macos" | "linux";

export function platformOf(userAgent: string = typeof navigator === "undefined" ? "" : navigator.userAgent): Platform {
  if (/Windows/i.test(userAgent)) return "windows";
  if (/Mac OS|Macintosh/i.test(userAgent)) return "macos";
  return "linux";
}

const REFUSED: Record<Platform, string> = {
  windows: "Windows: Settings → Privacy & security → Microphone, and let desktop apps use it.",
  macos: "macOS: System Settings → Privacy & Security → Microphone, and turn Imperium on.",
  linux: "Linux: your desktop's privacy settings (in GNOME, Settings → Privacy → Microphone) or sound settings.",
};

/** Why the microphone could not be opened, in words. */
export function microphoneError(error: unknown, platform: Platform = platformOf()): string {
  const name = error instanceof DOMException ? error.name : "";
  if (name === "NotAllowedError" || name === "SecurityError") {
    return `Microphone access was refused. Allow it in ${REFUSED[platform]}`;
  }
  if (name === "NotFoundError") return "No microphone was found.";
  if (name === "NotSupportedError" || name === "NotReadableError") {
    return "This window cannot use a microphone. Check that one is connected and free, or type the message instead.";
  }
  return error instanceof Error ? error.message : String(error);
}

/**
 * What a failed transcription says: the daemon's "not set up" refusal (imperium-core
 * `attachments.rs`) becomes where to turn speech-to-text on, without its configuration keys;
 * anything else keeps its own words.
 */
export function transcribeError(error: unknown): string {
  const text = error instanceof Error ? error.message : String(error);
  if (/speech-to-text is not set up/i.test(text)) {
    return "Speech-to-text is not set up. Turn it on in Settings → Media and voice, then hold the microphone again.";
  }
  return text;
}
