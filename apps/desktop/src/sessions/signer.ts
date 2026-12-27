// What the app says about a bundle's signer. A signature names who made a bundle; it never makes
// the content trusted.

import type { SigningPinsResult } from "@imperium/protocol";

export const SIGNATURE_WARNING = "a signature identifies who produced this; it does not make the content safe";

/** The SHA-256 of a public key written in hex: what `signing.pin` names. */
export async function fingerprint(publicKey: string): Promise<string> {
  const bytes = Uint8Array.from(publicKey.match(/../g) ?? [], (pair) => parseInt(pair, 16));
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** The name the user gave this key, or null: another key's name is never shown for it. */
export const pinnedName = (pins: SigningPinsResult, of: string): string | null =>
  (pins.pins ?? []).find((pin) => pin.fingerprint === of)?.name ?? null;
