import type { RemoteStatusResult } from "@imperium/protocol";

export const REMOTE_DISCLOSURE =
  "Away from home sends your phone's connection through the Imperium relay. The relay cannot read what you send, but it keeps metadata linked to your account: which computer and phone connect, when, and how much. Software on this computer can evade the gates that keep agents from turning this on or hiding it.";

/** What the title bar shows while the state is on; null while it is off. A missing account reads "unknown", never an earlier one. */
export function remoteIndicator(status: RemoteStatusResult | null): string | null {
  if (!status?.on) return null;
  return `Remote on: ${status.account_email ?? "unknown account"} (${status.fingerprint ?? "unknown computer"})`;
}
