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

// The import of one site's cookies from another browser (panels/CookieImportDialog.tsx). Its two
// calls go through the app's own commands like the rest: names, counts and the site cross here,
// never a cookie.

export type CookieTarget = "shared" | "per_session" | "off";

export type CookieSource = { id: string; browser: string; name: string };

/** What an import would do; its `id` is what confirming names. */
export type CookiePreview = {
  id: string;
  site: string;
  source: string;
  count: number;
  skipped: Record<string, number>;
  target: CookieTarget;
};

export type CookieSources = { sources: CookieSource[]; target: CookieTarget; preview?: CookiePreview };

export type CookieImported = { site: string; imported: number; skipped: Record<string, number>; target: CookieTarget };

/** The other browsers' profiles; with `look`, also what importing that site from one would do. */
export async function cookieSources(invoke: Invoke, sessionId: string, look: { site?: string; source?: string } = {}): Promise<CookieSources> {
  return (await invoke("browser_cookie_sources", { session: sessionId, look })) as CookieSources;
}

/** Imports exactly what `preview` showed; `own` sends it to a profile of this session's own. */
export async function importCookies(invoke: Invoke, sessionId: string, preview: CookiePreview, own: boolean): Promise<CookieImported> {
  const { id, site, source, count } = preview;
  return (await invoke("browser_cookie_import", { session: sessionId, confirmed: { preview: id, site, source, count, own } })) as CookieImported;
}

const SKIPPED_WORDS: Record<string, string> = {
  app_bound: "sealed by the browser to itself",
  unknown_format: "stored in a form Imperium cannot read",
  key_unavailable: "the system key was not given",
  undecryptable: "the system key did not open them",
  host_mismatch: "sealed for another site",
  container: "in a container or private window",
  partitioned: "kept for one embedding site only",
  expired: "expired",
};

export const skippedTotal = (skipped: Record<string, number>): number => Object.values(skipped).reduce((sum, count) => sum + count, 0);

/** One line a reason, for the left-out cookies. */
export const skippedLines = (skipped: Record<string, number>): string[] =>
  Object.entries(skipped).map(([reason, count]) => `${count}: ${SKIPPED_WORDS[reason] ?? "left out"}`);

/** What the dialog says when the source browser seals cookies to itself; null when it does not. */
export function sealedWords(browser: string, preview: CookiePreview): string | null {
  const sealed = preview.skipped.app_bound ?? 0;
  if (!sealed) return null;
  const out = `${sealed} cookie${sealed === 1 ? " is" : "s are"} left out`;
  return `${browser} protects cookies for ${preview.site} so that only ${browser} can read them: ${out}. To sign in to ${preview.site} with them, sign in here by hand instead: take the browser over and sign in.`;
}

export const targetWords = (target: CookieTarget): string =>
  target === "shared"
    ? "The shared browser profile. Every session sees what is in it."
    : target === "per_session"
      ? "This session's own browser profile."
      : "Cookies are off for this session, so nothing can be imported.";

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
