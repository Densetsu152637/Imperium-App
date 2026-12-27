// The Princeps deployment model in the local models view. It renders nothing until the daemon
// offers an approved package with a source.

import { useCallback, useEffect, useState } from "react";
import type { ModelHouseStatus } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice } from "@imperium/ui";
import { wideningCaller } from "../../daemon/userCall";
import { canInstall, houseState, offered } from "./princeps";

export function PrincepsCard({ client, onInstalled }: { client: DaemonClient | null; onInstalled: () => void }) {
  const [status, setStatus] = useState<ModelHouseStatus | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    if (!client) return;
    try {
      setStatus(await client.call<ModelHouseStatus>("models.house", {}));
    } catch {
      // A daemon without this method offers nothing.
      setStatus(null);
    }
  }, [client]);

  useEffect(() => void load(), [load]);
  const installing = status?.installing ?? false;
  useEffect(() => {
    if (!installing) return;
    const timer = window.setInterval(() => void load(), 2000);
    return () => window.clearInterval(timer);
  }, [installing, load]);
  const installed = status?.installed ?? false;
  useEffect(() => {
    if (installed) onInstalled();
    // eslint-disable-next-line react-hooks/exhaustive-deps -- only when it becomes installed
  }, [installed]);

  if (!offered(status)) return null;

  const install = async () => {
    if (!client) return;
    setError(null);
    try {
      setStatus(await wideningCaller(client).call<ModelHouseStatus>("models.install_house", {}));
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    }
  };

  return (
    <section className="card" aria-labelledby="princeps-card-title">
      <h3 id="princeps-card-title">{status.name}</h3>
      <p className="muted" role="status">
        {houseState(status)}
      </p>
      {status.unmet.map((line) => (
        <Notice key={line} tone="warn">
          {line}
        </Notice>
      ))}
      {(error ?? status.error) && <Notice tone="danger">{error ?? status.error}</Notice>}
      {!status.installed && (
        <button className="small" disabled={!canInstall(status)} onClick={() => void install()}>
          Download
        </button>
      )}
    </section>
  );
}
