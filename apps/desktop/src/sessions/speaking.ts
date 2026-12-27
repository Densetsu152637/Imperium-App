// Which start of speech a live region should announce. Free of React so node's test runner can
// import it.

import type { SpeechRequest } from "./player.ts";
import { PREVIEW_KEY, PERSONALITY_PREVIEW } from "./voiceOptions.ts";

const starts = new WeakMap<SpeechRequest, number>();
const counter = { starts: 0 };

/**
 * A number for the start `playing` came from (the same one for as long as it plays), or null when
 * this region says nothing: nothing plays, or it is another region's. Without `only`, every reading
 * but the Settings previews.
 */
export function speakingStart(playing: SpeechRequest | null, only?: string): number | null {
  if (!playing) return null;
  const preview = playing.key === PREVIEW_KEY || playing.key === PERSONALITY_PREVIEW;
  if (only === undefined ? preview : playing.key !== only) return null;
  let start = starts.get(playing);
  if (start === undefined) starts.set(playing, (start = ++counter.starts));
  return start;
}
