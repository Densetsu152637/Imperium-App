// The Imperium Cloud account as the title bar, Settings and the tour read it. Reading the status
// asks the daemon only; the balance is asked of the gateway once somebody has signed in.

import { useCallback, useEffect, useState } from "react";

import type { CloudStatusResult, CloudUsageResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { accountValues, type AccountValue } from "../models/cloudAccount";

const listeners = new Set<() => void>();
const BALANCE_MS = 5 * 60 * 1000;

/** Every view of the account reads it again. */
export const cloudAccountChanged = (): void => listeners.forEach((listener) => listener());

/** Null status while there is no daemon, on a server, or with a daemon that has no `cloud.*`. */
export function useCloudAccount(client: DaemonClient | null) {
  const own = client && client.daemon?.server !== true ? client : null;
  const [read, setRead] = useState<{ client: DaemonClient; status: CloudStatusResult; balance?: AccountValue } | null>(null);

  const load = useCallback(async () => {
    if (!own) return;
    try {
      const status = await own.call<CloudStatusResult>("cloud.status", {});
      setRead({ client: own, status });
      if (!status.signed_in) return;
      const view = await own.call<CloudUsageResult>("cloud.usage", { group_by: "account" });
      setRead({ client: own, status, balance: accountValues(view).get("balance") });
    } catch {
      // Without an answer the views show no balance, or no account at all.
    }
  }, [own]);

  useEffect(() => {
    void load();
    const listener = () => void load();
    listeners.add(listener);
    const timer = setInterval(listener, BALANCE_MS);
    return () => {
      listeners.delete(listener);
      clearInterval(timer);
    };
  }, [load]);

  const current = read && read.client === own ? read : null;
  return { status: current?.status ?? null, balance: current?.balance };
}
