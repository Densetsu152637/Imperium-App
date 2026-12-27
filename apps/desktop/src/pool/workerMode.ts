// What the header knows of worker mode. There is no setting and no dismissal: the words follow the
// daemon's own answer to `pool.worker.status`. Inside the app they come from the local daemon
// whatever server the window shows (`pool_indicator`, which also drives the tray).

import { invoke, isTauri } from "@tauri-apps/api/core";
import type { PoolWorkerMode } from "@imperium/protocol";
import { callAsUser, type Caller } from "../daemon/userCall";
import { cell } from "../shared/cell.ts";

export type Shown = Pick<PoolWorkerMode, "enabled" | "paused">;

const listeners = cell<ReadonlySet<(mode: Shown) => void>>(new Set());

/** Tells the header at once what a change in Settings answered. */
export const publishWorkerMode = (mode: Shown) => listeners.get().forEach((listener) => listener(mode));

export const onWorkerMode = (listener: (mode: Shown) => void) => {
  listeners.set(new Set([...listeners.get(), listener]));
  return () => listeners.set(new Set([...listeners.get()].filter((other) => other !== listener)));
};

/** Worker mode of this computer's daemon; `null` when it has none to report. */
export async function readWorkerMode(client: Caller | null): Promise<Shown | null> {
  try {
    if (isTauri()) return await invoke<Shown | null>("pool_indicator");
    return client ? await callAsUser<PoolWorkerMode>(client, "pool.worker.status", {}) : null;
  } catch {
    return null;
  }
}
