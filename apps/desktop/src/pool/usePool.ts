// What the session and the Resources panel know of the pool. A daemon without it, a window on
// another daemon or a computer with no paired worker gives nothing: no group, chip or error.

import { useEffect, useState } from "react";
import type { PoolStatusResult, PoolWorker, SessionAgentsResult } from "@imperium/protocol";

import { callAsUser, type Caller } from "../daemon/userCall";
import { machinesOf } from "./view";

const REFRESH_MS = 5000;
const NONE: PoolWorker[] = [];

/** The computers this one sends work to, read again while the caller is shown. */
export function usePoolWorkers(client: Caller | null): PoolWorker[] {
  const [workers, setWorkers] = useState<PoolWorker[]>(NONE);
  useEffect(() => {
    setWorkers(NONE);
    if (!client) return;
    let live = true;
    const read = () =>
      void callAsUser<PoolStatusResult>(client, "pool.status", {}).then(
        (status) => live && setWorkers(status?.workers ?? NONE),
        () => live && setWorkers(NONE),
      );
    read();
    const timer = window.setInterval(read, REFRESH_MS);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, [client]);
  return workers;
}

/** Which computer each subagent of `sessionId` runs on; `changed` says when to ask again. */
export function useMachines(client: Caller | null, sessionId: string | null, changed: string): Record<string, string> {
  const [machines, setMachines] = useState<Record<string, string>>({});
  useEffect(() => {
    setMachines({});
    if (!client || !sessionId || !changed) return;
    let live = true;
    client.call<SessionAgentsResult>("session.agents", { session_id: sessionId }).then(
      (result) => live && setMachines(machinesOf(result?.agents ?? [])),
      () => {},
    );
    return () => {
      live = false;
    };
  }, [client, sessionId, changed]);
  return machines;
}
