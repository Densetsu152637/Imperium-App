// The consent card for speech that would leave the machine. The daemon never prompts: it refuses
// with VOICE_CONSENT_REQUIRED, and the app asks only after something the user did in a visible
// window.

import type { VoiceTargetResult } from "@imperium/protocol";

/** `codes::VOICE_CONSENT_REQUIRED` of the daemon. */
export const VOICE_CONSENT_REQUIRED = -32015;

export type ConsentKind = "audio" | "text";
export type ConsentChoice = "once" | "always" | null;

export type ConsentAsk = { endpoint: string; origin: string; kind: ConsentKind };

export const needsConsent = (error: unknown): boolean =>
  typeof error === "object" && error !== null && (error as { code?: unknown }).code === VOICE_CONSENT_REQUIRED;

/** The voice status while a recording is transcribed: names the host when it is a hosted one. */
export function transcribingText(target: VoiceTargetResult | null): string {
  return target?.target === "hosted" && target.host ? `Transcribing on ${target.host}…` : "Transcribing…";
}

/** What the card says: where it goes and what is sent. */
export function consentText(ask: ConsentAsk): string {
  const sent = ask.kind === "audio" ? "your recorded audio" : "the text of the reply";
  return `Send ${sent} to ${ask.origin}? It leaves this computer.`;
}

/**
 * Runs `send`; when the daemon refuses for lack of consent, shows the card (`choose`) and, unless
 * cancelled, records the choice for the endpoint as it is now and sends once more. A hidden window
 * never asks. Resolves to null when nothing was sent because the user cancelled.
 */
export async function sendWithConsent<T>(options: {
  send: () => Promise<T>;
  target: () => Promise<VoiceTargetResult>;
  choose: (ask: ConsentAsk) => Promise<ConsentChoice>;
  grant: (params: ConsentAsk & { mode: "once" | "always" }) => Promise<unknown>;
  visible: boolean;
  kind: ConsentKind;
}): Promise<T | null> {
  try {
    return await options.send();
  } catch (error) {
    if (!needsConsent(error) || !options.visible) throw error;
    const found = await options.target();
    if (!found.endpoint || !found.host) throw error;
    const ask = { endpoint: found.endpoint, origin: found.host, kind: options.kind };
    const mode = await options.choose(ask);
    if (mode === null) return null;
    await options.grant({ ...ask, mode });
    return options.send();
  }
}
