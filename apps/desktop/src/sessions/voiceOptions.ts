// What the voice picker in Settings offers for `voice.speak.engine`. Kept free of React so
// node's test runner can import it.

import type { VoiceOffer, VoiceVoicesResult } from "@imperium/protocol";

/** What Preview reads: a fixed sentence, so voices compare like with like. */
export const PREVIEW_SENTENCE = "This is how your replies will sound when Imperium reads them aloud.";

/** The key the preview plays under, apart from every message's. */
export const PREVIEW_KEY = "voice-preview";
export const PERSONALITY_PREVIEW = "personality-preview";

export type VoiceOption = { value: string; label: string; description?: string };

export type VoicePicker = {
  /** `null`: the engine lists no voices, so the id is typed. */
  options: VoiceOption[] | null;
  /** The licence and attribution of the chosen voice, or whose voice it is. */
  attribution: string;
};

const DEFAULT: VoiceOption = { value: "", label: "Engine default" };

const offered = (voice: VoiceOffer): VoiceOption => ({ value: voice.id, label: voice.id, description: voice.license });

/**
 * The picker for `engine`, given the daemon's `voice.voices` (null while it is read) and the
 * system's voice names. `auto` speaks with Kokoro once it is set up, else the system's voices.
 */
export function voicePicker(engine: string, value: string, daemon: VoiceVoicesResult | null, system: readonly string[]): VoicePicker {
  const kind = engine === "auto" ? (daemon?.kokoro_ready ? "kokoro" : "os") : engine;
  if (kind !== "kokoro" && kind !== "os") return { options: null, attribution: "" };
  const voices =
    kind === "kokoro" ? (daemon?.voices ?? []).filter((voice) => voice.engine === "kokoro").map(offered) : system.map((name) => ({ value: name, label: name }));
  const options: VoiceOption[] = [DEFAULT, ...voices];
  if (value !== "" && !options.some((option) => option.value === value)) {
    options.push({ value, label: value, description: "Not found: the engine's default is used" });
  }
  const chosen = daemon?.voices.find((voice) => voice.id === value);
  let attribution = "";
  if (kind === "os") attribution = "System voices are provided by your operating system, under its terms.";
  else if (chosen) attribution = `${chosen.attribution} (${chosen.license})`;
  else if (voices.length > 0) attribution = "Each voice lists its licence; the chosen one's attribution is shown here.";
  return { options, attribution };
}
