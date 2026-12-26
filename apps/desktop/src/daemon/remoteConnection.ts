// The native relay gives this window an authenticated handshake and an opaque handle.
import { Channel, invoke } from "@tauri-apps/api/core";
import { DaemonClient, RpcError, type RpcTransport } from "@imperium/client";
import type { ErrorObject, HandshakeResult, Notification } from "@imperium/protocol";

export type ServerTarget =
  | { kind: "tls"; url: string; pin: string }
  | { kind: "ssh"; destination: string; folder: string };
export type ServerProfile = { name: string; target: ServerTarget };
/** A saved profile with the name of the native secret for its credential (none for SSH). */
export type SavedServer = ServerProfile & { credential: string | null };
type Catalog = { ssh: boolean; profiles: SavedServer[] };
type CatalogAction = { action: "list" } | { action: "add"; profile: ServerProfile } | { action: "remove"; name: string };

export const serverProfiles = (action: CatalogAction) => invoke<Catalog>("remote_profiles", { action });
export const testServer = (name: string) => invoke<HandshakeResult>("remote_test", { name });

export const SERVER_SELECTION = "imperium.desktopServer";
export function savedServer(): string | null {
  try {
    return localStorage.getItem(SERVER_SELECTION);
  } catch {
    return null;
  }
}

export function rememberServer(name: string | null): void {
  try {
    if (name) localStorage.setItem(SERVER_SELECTION, name);
    else localStorage.removeItem(SERVER_SELECTION);
  } catch {
    // The current attempt can still use the chosen profile.
  }
}

type RelayEvent = { kind: "notification"; value: Notification } | { kind: "closed" };
type RemoteAttempt = { client: Promise<DaemonClient>; close: () => Promise<void> };
const MAX_EARLY_EVENTS = 256;

function relayError(reason: unknown): Error {
  const error = reason as Partial<ErrorObject> | null;
  if (typeof error?.code === "number" && typeof error.message === "string") {
    return new RpcError({ code: error.code, message: error.message, data: error.data });
  }
  return reason instanceof Error ? reason : new Error(typeof reason === "string" ? reason : "The server connection has closed.");
}

export function openServer(name: string): RemoteAttempt {
  const handle = crypto.randomUUID();
  const events = new Channel<RelayEvent>();
  const notifications = new Set<(value: Notification) => void>();
  const closeListeners = new Set<() => void>();
  const early: Notification[] = [];
  // Finish native reservation before cancellation can be delivered. The subsequent open
  // only consumes the existing handle and can arrive after its close without selecting it.
  const registered = invoke<null>("remote_open", { handle, events: new Channel<RelayEvent>() });
  let pendingClose: Promise<void> | undefined;
  const close = (): Promise<void> => {
    if (pendingClose) return pendingClose;
    pendingClose = registered.then(() => invoke<void>("remote_close", { handle })).catch(() => undefined);
    events.onmessage = () => {};
    early.length = 0;
    notifications.clear();
    closeListeners.forEach((listener) => listener());
    closeListeners.clear();
    return pendingClose;
  };
  const call = <Result,>(method: string, params: unknown = {}) =>
    pendingClose
      ? Promise.reject<Result>(new Error("The server connection has closed."))
      : invoke<Result>("remote_call", { handle, method, params }).catch((reason: unknown) => Promise.reject(relayError(reason)));
  const transport: RpcTransport = {
    call,
    notify: (method, params) => { void call(method, params).catch(() => {}); },
    onNotification: (listener) => {
      if (!pendingClose) {
        notifications.add(listener);
        early.splice(0).forEach(listener);
      }
      return () => { notifications.delete(listener); };
    },
    onClose: (listener) => {
      if (pendingClose) listener();
      else closeListeners.add(listener);
    },
    close: () => { void close(); },
  };
  events.onmessage = (event) => {
    if (pendingClose) return;
    if (event.kind === "closed") {
      void close();
    } else if (notifications.size) {
      notifications.forEach((listener) => listener(event.value));
    } else if (early.length < MAX_EARLY_EVENTS) {
      early.push(event.value);
    } else {
      void close();
    }
  };
  const client = registered.then(() => {
    if (pendingClose) throw relayError(null);
    return invoke<HandshakeResult>("remote_open", { name, handle, events });
  }).then((handshake) => {
    if (pendingClose) throw relayError(null);
    const authenticated = new DaemonClient(transport);
    authenticated.daemon = handshake;
    return authenticated;
  }).catch(async (reason: unknown) => {
    await close();
    throw relayError(reason);
  });
  return { client, close };
}
