// Whether to tell the user their secrets are in the file fallback. The daemon says so in the
// handshake; an older one, or a keychain or folder store, says nothing.

import type { Status } from "./ConnectionBanner.tsx";

export function secretsNotice(status: Status): string | null {
  if (status.kind !== "connected") return null;
  return status.client.daemon?.secrets_fallback || null;
}
