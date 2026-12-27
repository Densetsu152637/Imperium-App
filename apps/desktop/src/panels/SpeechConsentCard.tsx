// The consent card of a reading the user started, shown beside what started it: the text goes to a
// hosted speech service only once they allow it.

import { useId, useSyncExternalStore } from "react";
import { player } from "../sessions/player.ts";
import { consentText } from "../sessions/voiceConsent.ts";

export function SpeechConsentCard({ readingKey }: { readingKey: string }) {
  const { consent } = useSyncExternalStore(player.subscribe, player.state);
  const textId = useId();
  if (!consent || consent.key !== readingKey) return null;
  return (
    <span className="ptt-status consent" role="alertdialog" aria-label="Send speech to a hosted service" aria-describedby={textId}>
      <span id={textId}>{consentText(consent.ask)}</span>
      <button type="button" onClick={() => consent.answer("once")}>
        Allow once
      </button>
      <button type="button" onClick={() => consent.answer("always")}>
        Always for this endpoint
      </button>
      {/* Focus starts on the answer that sends nothing. */}
      <button type="button" autoFocus onClick={() => consent.answer(null)}>
        Cancel
      </button>
    </span>
  );
}
