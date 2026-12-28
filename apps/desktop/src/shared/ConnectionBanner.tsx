// A slim bar above the workspace while the daemon is away: why, and how to reach it.

import { useState } from "react";

import { Notice } from "@imperium/ui";
import type { DaemonClient, DaemonConnection } from "@imperium/client";
import { insideTauri } from "../daemon/connection.ts";
import type { Daemon } from "./DaemonControl.tsx";

export type Status = { kind: "connecting"; serverName?: string | null } | { kind: "connected"; client: DaemonClient; serverName?: string | null } | { kind: "failed"; message: string; serverName?: string | null };

/**
 * Which daemon the window belongs to, connected or not: the selected server's name, else `local`. A
 * window or form that holds a draft takes it as (part of) its key, so a draft made for one daemon
 * is dropped by a switch and never saved on another; losing the connection keeps it.
 */
export const daemonKey = (status: Pick<Status, "serverName">): string => (status.serverName ? `server:${status.serverName}` : "local");

export function ConnectionBanner({
  status,
  onConnect,
  daemon,
  onUseLocal,
  onOpenServers,
}: {
  status: Status;
  onConnect: (connection?: DaemonConnection) => void;
  daemon: Daemon | null;
  /** Leaves the selected server for this computer's daemon. */
  onUseLocal?: () => void;
  /** Opens Settings on the saved servers; absent in a window without Settings. */
  onOpenServers?: () => void;
}) {
  const [url, setUrl] = useState("");
  const [token, setToken] = useState("");
  if (status.kind === "connecting") {
    return (
      <div className="connection-banner" data-state="connecting" role="status">
        <span className="daemon-dot" aria-hidden="true" /> Connecting to Imperium Core…
      </div>
    );
  }
  return (
    <div className="connection-banner" data-state="offline" role="status">
      <span className="daemon-dot" aria-hidden="true" />
      <span className="connection-message">
        <strong>Imperium Core is not connected.</strong> {status.kind === "failed" ? status.message : ""} Showing what was
        last known.
      </span>
      {daemon?.error && <Notice tone="danger" className="connection-error">{daemon.error}</Notice>}
      {!status.serverName && daemon?.status.can_start && !daemon.status.running && (
        <button className="primary" onClick={() => daemon.run("start")} disabled={daemon.busy !== null}>
          {daemon.busy ? "Starting…" : "Start Imperium Core"}
        </button>
      )}
      {insideTauri() ? (
        <>
          <button onClick={() => onConnect()}>Retry</button>
          {status.serverName && onUseLocal && <button onClick={onUseLocal}>Use local daemon</button>}
          {status.serverName && onOpenServers && <button onClick={onOpenServers}>Server settings</button>}
        </>
      ) : (
        <form
          className="connection-form"
          onSubmit={(event) => {
            event.preventDefault();
            onConnect({ url: url.trim(), token: token.trim() });
          }}
        >
          <input aria-label="Daemon URL" placeholder="ws://127.0.0.1:port/rpc" value={url} onChange={(e) => setUrl(e.target.value)} />
          <input aria-label="Token" placeholder="token" type="password" value={token} onChange={(e) => setToken(e.target.value)} />
          <button type="submit" className="primary">
            Connect
          </button>
        </form>
      )}
    </div>
  );
}
