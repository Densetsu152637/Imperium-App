// The dictation language (`voice.language`): what the composer offers, and why it may refuse to
// record before it opens the microphone (`voice.status`).
import type { VoiceStatusResult } from "@imperium/protocol";

/** The languages the composer's menu offers; any other tag already set is listed too. */
export const DICTATION_LANGUAGES: ReadonlyArray<readonly [string, string]> = [
  ["auto", "Auto"],
  ["en", "English"],
  ["de", "Deutsch"],
  ["es", "Español"],
  ["fr", "Français"],
  ["it", "Italiano"],
  ["nl", "Nederlands"],
  ["pl", "Polski"],
  ["pt", "Português"],
  ["ru", "Русский"],
  ["ja", "日本語"],
  ["ko", "한국어"],
  ["zh", "中文"],
];

export function languageOptions(current: string): ReadonlyArray<readonly [string, string]> {
  return DICTATION_LANGUAGES.some(([tag]) => tag === current)
    ? DICTATION_LANGUAGES
    : [...DICTATION_LANGUAGES, [current, current] as const];
}

/** Why nothing should be recorded, or null. */
export function languageRefusal(status: VoiceStatusResult | null | undefined): string | null {
  if (!status?.english_only) return null;
  const language = status.language.trim().toLowerCase();
  if (language === "" || language === "auto" || language.split("-")[0] === "en") return null;
  return `${status.model} only transcribes English. Choose a multilingual model such as ggml-base.bin in Settings → Media and voice, or set the dictation language to Auto.`;
}
