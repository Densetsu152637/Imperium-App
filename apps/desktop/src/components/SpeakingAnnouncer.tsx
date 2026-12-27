// "Reading aloud", said politely once per start of the window's player. The live region is always
// there; a new start puts a new node in it, so it is said again even when one reading replaces
// another. The voice previews in Settings have their own region inside the dialog (`only`).

import { useSyncExternalStore } from "react";
import { player } from "../sessions/player";
import { speakingStart } from "../sessions/speaking";

export function SpeakingAnnouncer({ only }: { only?: string }) {
  const { playing } = useSyncExternalStore(player.subscribe, player.state);
  const start = speakingStart(playing, only);
  return (
    <span className="visually-hidden" role="status" data-speaking-announcer="">
      {start !== null && <span key={start}>Reading aloud</span>}
    </span>
  );
}
