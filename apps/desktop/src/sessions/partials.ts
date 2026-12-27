// Live provisional text while recording (`voice.partials`): every interval, the last window of
// audio is transcribed on this machine. One request at a time; a failed one is ignored, and a reply
// that arrives after the recording ended is dropped. The final pass transcribes everything.

export const PARTIAL_INTERVAL_MS = 1500;
/** The most audio one provisional request carries. */
export const PARTIAL_WINDOW_S = 20;

export type PartialLoopInputs = {
  /** The last `seconds` of the recording, or null while there is nothing to send. */
  snapshot: (seconds: number) => Blob | null;
  send: (audio: Blob, sequence: number) => Promise<{ text: string; partial?: number }>;
  show: (text: string) => void;
  elapsedMs: () => number;
  /** Repeats `tick`; returns the way to stop it. Tests give a fake clock. */
  every?: (tick: () => void, ms: number) => () => void;
};

const everyInterval = (tick: () => void, ms: number) => {
  const timer = setInterval(tick, ms);
  return () => clearInterval(timer);
};

/** Starts the loop; the returned function ends it and drops whatever is still in flight. */
export function startPartials({ snapshot, send, show, elapsedMs, every = everyInterval }: PartialLoopInputs): () => void {
  let ended = false;
  let busy = false;
  let sequence = 0;
  const stop = every(() => {
    if (ended || busy) return;
    const audio = snapshot(PARTIAL_WINDOW_S);
    if (!audio) return;
    busy = true;
    const sent = ++sequence;
    const cut = elapsedMs() > PARTIAL_WINDOW_S * 1000;
    void send(audio, sent)
      .then((result) => {
        if (ended || result.partial !== sent) return;
        const text = result.text.trim();
        show(text && cut ? `… ${text}` : text);
      })
      .catch(() => {})
      .finally(() => {
        busy = false;
      });
  }, PARTIAL_INTERVAL_MS);
  return () => {
    ended = true;
    stop();
  };
}
