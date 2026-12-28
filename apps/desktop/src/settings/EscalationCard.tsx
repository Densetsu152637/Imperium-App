// Settings → Agents: the switch that binds Consul escalation in the user's own configuration.

import { useState } from "react";
import type { ConfigSetResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice, useConfirm } from "@imperium/ui";

import { wideningCaller } from "../daemon/userCall";
import { setEscalation } from "./escalation";

export function EscalationCard({ client, profile, onWritten }: { client: DaemonClient; profile: string; onWritten: (restart: boolean) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [question, confirm] = useConfirm();
  const on = profile !== "";

  const change = async (next: boolean) => {
    setBusy(true);
    setError(null);
    let restart = false;
    try {
      const written = await setEscalation(next, confirm, async (key, value) => {
        const result = await wideningCaller(client).call<ConfigSetResult>("config.set", { key, value });
        restart ||= result.restart;
      });
      if (written) onWritten(restart);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {question}
      <label>
        <input type="checkbox" checked={on} disabled={busy} onChange={(event) => void change(event.target.checked)} /> Consul escalation
      </label>
      <p>{on && profile !== "consul" ? `Bound to the profile ${profile}. ` : ""}Changes apply once imperium-core has restarted. Work mode only.</p>
      {error && <Notice tone="danger">{error}</Notice>}
    </>
  );
}
