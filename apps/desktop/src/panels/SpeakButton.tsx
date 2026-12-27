// The speaker button of one assistant message: reads it aloud, and stops while it plays.

import { Square, Volume2 } from "lucide-react";
import { useSyncExternalStore } from "react";
import { IconButton } from "../components/IconButton.tsx";
import { isReading, messageKey, player } from "../sessions/player.ts";
import { SpeechConsentCard } from "./SpeechConsentCard.tsx";

export function SpeakButton({ event, text }: { event: number | undefined; text: string }) {
  const state = useSyncExternalStore(player.subscribe, player.state);
  const key = messageKey(event, text);
  const playing = isReading(state, key, text);
  return (
    <>
      <IconButton
        icon={playing ? Square : Volume2}
        label={playing ? "Stop reading this reply" : "Read this reply aloud"}
        tooltip={playing ? "Stop reading" : "Read aloud"}
        size="sm"
        className={playing ? "message-action speak playing" : "message-action speak"}
        onClick={() => (playing ? player.stop() : void player.play({ key, texts: [text] }))}
      />
      <SpeechConsentCard readingKey={key} />
      {state.failed?.key === key && (
        <span className="speak-failed muted" role="alert">
          {state.failed.message}
        </span>
      )}
    </>
  );
}
