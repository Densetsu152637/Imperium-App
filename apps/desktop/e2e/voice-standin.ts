// The one microphone and audio stand-in of the browser checks. A test browser has no microphone and
// its audio cannot be heard, so `getUserMedia` answers an empty stream, the audio graph records
// nothing, and clips are only counted. Call it before the app opens.

import type { Page } from "@playwright/test";

/** What the stand-in saw: clips started and stopped. */
export type Heard = { refused: boolean; played: number; stopped: number };

type Standing = { __voice: Heard };

export async function standInAudio(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const heard = { refused: false, played: 0, stopped: 0 };
    Object.defineProperty(window, "__voice", { value: heard });
    class Context {
      sampleRate = 48_000;
      currentTime = 0;
      destination = {};
      audioWorklet = { addModule: async () => {} };
      createMediaStreamSource = () => ({ connect() {}, disconnect() {} });
      resume = async () => {};
      close = async () => {};
      // A clip that never ends by itself: it plays until something stops it.
      decodeAudioData = async () => ({ duration: 30 });
      createBufferSource = () => ({
        buffer: null,
        onended: null,
        connect() {},
        start: () => void (heard.played += 1),
        stop: () => void (heard.stopped += 1),
      });
    }
    class Node {
      port = { onmessage: null };
      connect(): void {}
      disconnect(): void {}
    }
    Object.defineProperty(window, "AudioContext", { value: Context, configurable: true });
    Object.defineProperty(window, "AudioWorkletNode", { value: Node, configurable: true });
    Object.defineProperty(navigator, "mediaDevices", {
      // A stream with no tracks (a test WebKit has no `MediaStream` to construct).
      value: {
        getUserMedia: async () => {
          if (heard.refused) throw new DOMException("Permission denied", "NotAllowedError");
          return { getTracks: () => [] };
        },
      },
      configurable: true,
    });
  });
}

export const heard = (page: Page): Promise<Heard> => page.evaluate(() => (window as unknown as Standing).__voice);

/** From now on the microphone permission is refused. */
export const refuseMicrophone = (page: Page): Promise<void> =>
  page.evaluate(() => void ((window as unknown as Standing).__voice.refused = true));
