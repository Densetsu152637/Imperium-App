// The native side's commands and events. It owns the connections and the device tokens; nothing
// here ever sees a token (`src-tauri/src/bridge`).

import { Channel, invoke } from "@tauri-apps/api/core";

import type { PairingEntry } from "../pairing.tsx";
import { toError } from "./errors.ts";

/** Where a computer's link stands (`LinkStatus` in `src-tauri/src/bridge/mod.rs`). */
export type LinkStatus = "connecting" | "connected" | "offline" | "unpaired" | "certificate_changed" | "stopped";

export type ComputerView = { id: string; name: string; address: string; status: LinkStatus; message?: string; scopes?: string[] };

export type BridgeEvent =
  | { type: "status"; computer: ComputerView }
  | { type: "notification"; computer: string; method: string; params: unknown };

export interface Native {
  computers(): Promise<ComputerView[]>;
  pair(entry: PairingEntry, device: string): Promise<ComputerView>;
  unpair(computer: string): Promise<void>;
  reconnect(computer: string): Promise<void>;
  call(computer: string, method: string, params: unknown): Promise<unknown>;
  /** Hears every event from now on; returns an unsubscribe function. */
  subscribe(listener: (event: BridgeEvent) => void, failed: (error: Error) => void): () => void;
  openLink(url: string): Promise<void>;
}

/** The notification switches (`NotifySettings` in `src-tauri/src/notify.rs`). */
export type NotifySettings = { notifications: boolean; background: boolean; background_supported: boolean };

/** Whether calls that act on a computer wait for the app lock (`src-tauri/src/lock.rs`). */
export const signedIn = (): Promise<boolean> => command("signed_in");
/** Opens the system browser; resolves once the account key is stored natively. */
export const signIn = (): Promise<void> => command("sign_in");
export const signOut = (): Promise<void> => command("sign_out");
export const getLock = (): Promise<boolean> => command("get_lock");

/** Turning the lock off asks the user to authenticate, and rejects when they do not. */
export const setLock = (enabled: boolean): Promise<void> => command("set_lock", { enabled });

export const notifySettings = (): Promise<NotifySettings> => command("notify_settings");

export const setNotifySettings = ({ notifications, background }: NotifySettings): Promise<void> =>
  command("set_notify_settings", { notifications, background });

const command = async <Result>(name: string, args?: Record<string, unknown>): Promise<Result> => {
  try {
    return await invoke<Result>(name, args);
  } catch (reason) {
    throw toError(reason);
  }
};

/**
 * The native side sends events to one place, the last that asked. The page asks once, at the first
 * `subscribe`, and shares what comes in: two requests in flight could be served in either order.
 */
function createNative(): Native {
  const listeners = new Set<(event: BridgeEvent) => void>();
  const stream: { opened: Promise<void> | null } = { opened: null };
  const open = async () => {
    const events = new Channel<BridgeEvent>((event) => {
      for (const listener of [...listeners]) listener(event);
    });
    await command<void>("rpc_subscribe", { events });
  };
  return {
    computers: () => command("computers"),
    pair: (entry, device) => command("pair", { entry, device }),
    unpair: (computer) => command("unpair", { computer }),
    reconnect: (computer) => command("reconnect", { computer }),
    call: (computer, method, params) => command("rpc_call", { computer, method, params: params ?? {} }),
    subscribe: (listener, failed) => {
      listeners.add(listener);
      stream.opened ??= open();
      stream.opened.catch((error: Error) => failed(error));
      return () => {
        listeners.delete(listener);
      };
    },
    openLink: (url) => command("open_link", { url }),
  };
}

export const native: Native = createNative();
