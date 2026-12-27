// Taking over a session's browser from the Browser panel, free of React so tests can run it
// (test/browserTakeover.test.ts). The daemon answers `session.browser_control` and
// `session.browser_act` only to the desktop app's own process on its local socket: the browser is
// signed in to what the user signed in to, and a driven browser asks no approval. So the panel
// goes through the app's own `browser_control` and `browser_act` commands
// (apps/desktop/src-tauri/src/browser_takeover.rs), never through its daemon client, whose
// loopback connection any mod's page could also open.

import type { BrowserAction, BrowserActResult, BrowserControlResult } from "@imperium/protocol";

/** The Tauri command bridge, injected so a test can stand in for it. */
export type Invoke = (command: string, args: Record<string, unknown>) => Promise<unknown>;

/** Takes the session's browser over (`user` true) or gives it back to the agent. */
export async function controlBrowser(invoke: Invoke, sessionId: string, user: boolean): Promise<BrowserControlResult> {
  return (await invoke("browser_control", { session: sessionId, user })) as BrowserControlResult;
}

/** Does what the user did in the session's browser while driving it. */
export async function actInBrowser(invoke: Invoke, sessionId: string, action: BrowserAction): Promise<BrowserActResult> {
  return (await invoke("browser_act", { session: sessionId, action })) as BrowserActResult;
}

/** Takes the session off the saved sign-ins, for good. */
export async function optOutOfCookies(invoke: Invoke, sessionId: string): Promise<void> {
  await invoke("browser_cookies_opt_out", { session: sessionId });
}

/** Deletes the shared profile: every saved sign-in. */
export async function clearBrowsingData(invoke: Invoke): Promise<void> {
  await invoke("browser_clear_data", {});
}

/** About ten requests a second; after a refusal or a failure the pane waits longer. */
export const PANE_INTERVAL_MS = 100;
export const PANE_RETRY_MS = 2000;

/**
 * Shows the live pane of the session's browser until the returned function is called, which also
 * tells the daemon to stop. One request at a time, so a slow window drops frames.
 */
export function watchPane(
  invoke: Invoke,
  sessionId: string,
  onFrame: (frame: string) => void,
  wait: (ms: number) => Promise<void> = (ms) => new Promise((done) => setTimeout(done, ms)),
): () => void {
  let stopped = false;
  void (async () => {
    while (!stopped) {
      let pause = PANE_INTERVAL_MS;
      try {
        const { frame } = (await invoke("browser_pane", { session: sessionId, show: true })) as { frame?: string };
        if (frame && !stopped) onFrame(frame);
      } catch {
        pause = PANE_RETRY_MS;
      }
      await wait(pause);
    }
    // After the last request, so the stop cannot be overtaken by it.
    await invoke("browser_pane", { session: sessionId, show: false }).catch(() => {});
  })();
  return () => {
    stopped = true;
  };
}
