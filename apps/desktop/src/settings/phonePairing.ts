// Pairing a phone from Settings: what the panel asks the app for and how long it shows the answer.
// The link holds the one-time secret, so it lives in the panel's state only: it is never stored
// or logged, and goes when it expires, when the box changes and when the panel closes.

import { withAttachedDaemon, type Bridge } from "../daemon/userCall.ts";

export type PairLink = { link: string; expires_in_s: number; modules: boolean[][] };

/** The scopes the box asks for; none leaves the daemon's default, read and approve. */
export const pairScopes = (resume: boolean): string[] => (resume ? ["read", "approve", "resume"] : []);

/** The app's own command, naming the daemon this window is attached to. */
export const requestPairLink = async (scopes: string[], bridge: Bridge): Promise<PairLink> =>
  (await withAttachedDaemon(bridge.invoke)("phone_pair_link", { scopes })) as PairLink;

/** Whether the window is the desktop app's, attached to this computer's own daemon. */
export async function onThisComputer(bridge: Bridge, token: string | null, server: boolean): Promise<boolean> {
  if (!bridge.inside || server || !token) return false;
  try {
    const local = (await bridge.invoke("daemon_endpoint", { autostart: false })) as { token: string };
    return local.token === token;
  } catch {
    return false;
  }
}

export type PairingView = {
  open: boolean;
  resume: boolean;
  busy: boolean;
  code: PairLink | null;
  expired: boolean;
  error: string | null;
};

export const CLOSED: PairingView = { open: false, resume: false, busy: false, code: null, expired: false, error: null };

/**
 * The panel's state. Each request makes the daemon drop the code before it, so requests go one
 * after another and one that is no longer wanted is never sent.
 */
export function createPairing(ask: (scopes: string[]) => Promise<PairLink>, changed: (view: PairingView) => void) {
  let view = CLOSED;
  let wanted = 0;
  let expiry: ReturnType<typeof setTimeout> | undefined;
  let last: Promise<void> = Promise.resolve();

  const show = (next: Partial<PairingView>) => {
    view = { ...view, ...next };
    changed(view);
  };
  const forget = () => {
    clearTimeout(expiry);
    wanted += 1;
  };
  /** Removes the code shown and asks for a new one. */
  const renew = (): Promise<void> => {
    forget();
    const mine = wanted;
    show({ busy: true, code: null, expired: false, error: null });
    last = last.then(async () => {
      if (mine !== wanted) return;
      try {
        const code = await ask(pairScopes(view.resume));
        if (mine !== wanted) return;
        expiry = setTimeout(() => show({ code: null, expired: true }), code.expires_in_s * 1000);
        show({ busy: false, code });
      } catch (failure) {
        if (mine === wanted) show({ busy: false, error: String(failure instanceof Error ? failure.message : failure) });
      }
    });
    return last;
  };

  return {
    renew,
    /** Opens the panel with the box off. */
    open: () => {
      show({ open: true, resume: false });
      return renew();
    },
    setResume: (resume: boolean) => {
      show({ resume });
      return renew();
    },
    close: () => {
      forget();
      show(CLOSED);
    },
  };
}

/** The light border a scanner needs around a QR code, in modules. */
export const QUIET_ZONE = 4;

/** The dark modules as one SVG path, inside the border, and the side of the whole picture. */
export function qrPath(modules: boolean[][]): { side: number; path: string } {
  const path = modules
    .flatMap((row, y) => row.map((dark, x) => (dark ? `M${x + QUIET_ZONE} ${y + QUIET_ZONE}h1v1h-1z` : "")))
    .join("");
  return { side: modules.length + 2 * QUIET_ZONE, path };
}

/** How long a code stays valid, in words. */
export const validFor = (seconds: number): string => {
  const minutes = Math.round(seconds / 60);
  return minutes >= 1 ? `${minutes} minute${minutes === 1 ? "" : "s"}` : `${seconds} seconds`;
};
