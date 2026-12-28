import type { DaemonClient } from "@imperium/client";
import type { VoiceConsent, VoiceConsentListResult } from "@imperium/protocol";
import { useCallback, useEffect, useState } from "react";
import { callGated } from "../daemon/userCall";
import { NO_VOICES, hasOsVoices } from "../sessions/speech";

/** The hosted services speech may be sent to without asking again; each can be removed. */
export function VoiceConsents({ client }: { client: DaemonClient | null }) {
  const [consents, setConsents] = useState<VoiceConsent[]>([]);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(() => {
    void client
      ?.call<VoiceConsentListResult>("voice.consent_list", {})
      .then((result) => setConsents(result.consents))
      .catch(() => setConsents([]));
  }, [client]);
  useEffect(load, [load]);
  // The system lists its voices a moment after the first ask, and says so with an event.
  const [voices, setVoices] = useState(() => hasOsVoices());
  useEffect(() => {
    if (typeof speechSynthesis === "undefined") return;
    const read = () => setVoices(hasOsVoices());
    read();
    speechSynthesis.addEventListener("voiceschanged", read);
    return () => speechSynthesis.removeEventListener("voiceschanged", read);
  }, []);

  const remove = ({ endpoint, origin, kind }: VoiceConsent) => {
    if (!client) return;
    setError(null);
    void callGated(client, "voice.consent_revoke", { endpoint, origin, kind })
      .then(load)
      .catch((failed: unknown) => setError(failed instanceof Error ? failed.message : String(failed)));
  };

  return (
    <section className="voice-consents" aria-label="Speech sent to hosted services">
      <h3>Speech sent to hosted services</h3>
      {consents.length === 0 && <p>Nothing is allowed always: Imperium asks before speech leaves this computer.</p>}
      <ul>
        {consents.map((consent) => (
          <li key={`${consent.endpoint} ${consent.origin} ${consent.kind}`}>
            {consent.kind === "audio" ? "Recorded audio" : "Reply text"} to {consent.origin} ({consent.endpoint}){" "}
            <button
              type="button"
              aria-label={`Remove: ${consent.kind === "audio" ? "recorded audio" : "reply text"} to ${consent.origin} (${consent.endpoint})`}
              onClick={() => remove(consent)}
            >
              Remove
            </button>
          </li>
        ))}
      </ul>
      {error && <p role="alert">{error}</p>}
      {!voices && <p>{NO_VOICES}</p>}
    </section>
  );
}
