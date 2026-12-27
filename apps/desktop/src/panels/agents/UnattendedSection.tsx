// What an agent needs to run unattended: the daemon at login (with its switch) and a machine that
// stays awake.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { InitiativeState } from "@imperium/protocol";
import { Notice, Switch } from "@imperium/ui";

import { wideningCaller } from "../../daemon/userCall.ts";

export interface Autostart {
  enabled: boolean;
  supported: boolean;
}

export const UNSUPPORTED_AUTOSTART =
  "This daemon cannot set itself to start at login: it is a server, runs from an AppImage, or is not an installed imperium-core.";

export function UnattendedView({
  autostart,
  busy,
  error,
  onSet,
  keepAwake,
}: {
  /** `initiative.keep_awake` and why it cannot work; undefined until known. */
  keepAwake?: { on: boolean; unavailable?: string };
  /** Undefined until the daemon has answered. */
  autostart: Autostart | undefined;
  busy: boolean;
  error: string | null;
  onSet: (enabled: boolean) => void;
}) {
  return (
    <section aria-label="Running unattended">
      <h4>Running unattended</h4>
      <p className="muted">
        With every window closed, this agent works only while the daemon runs and this machine is awake. Start the daemon at login
        so it is running after a restart.
      </p>
      <label>
        <Switch
          label="Start the daemon at login"
          checked={autostart?.enabled ?? false}
          disabled={busy || !autostart?.supported}
          onChange={onSet}
        />{" "}
        Start the daemon at login
      </label>
      {autostart && !autostart.supported && <p className="muted">{UNSUPPORTED_AUTOSTART}</p>}
      {keepAwake && (
        <p className="muted">
          Keep awake while agents work (initiative.keep_awake): {keepAwake.on ? "on" : "off"}.
          {keepAwake.on && keepAwake.unavailable ? ` Unavailable: ${keepAwake.unavailable}` : ""}
        </p>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function UnattendedSection({
  client,
  disabled,
  environmentId,
  agentId,
}: {
  client: DaemonClient | null;
  disabled?: boolean;
  environmentId: string;
  agentId: string;
}) {
  const [keepAwake, setKeepAwake] = useState<{ on: boolean; unavailable?: string }>();
  const [autostart, setAutostart] = useState<Autostart>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!client) return;
    let live = true;
    client.call<Autostart>("daemon.autostart_get", {}).then(
      (state) => live && setAutostart(state),
      (failure) => live && setError(`Could not read start at login: ${message(failure)}`),
    );
    return () => {
      live = false;
    };
  }, [client]);

  useEffect(() => {
    if (!client) return;
    let live = true;
    client.call<InitiativeState>("initiative.get", { environment_id: environmentId, agent_id: agentId }).then(
      (state) => live && state.keep_awake !== undefined && setKeepAwake({ on: state.keep_awake, unavailable: state.keep_awake_unavailable }),
      // The line is left out; the rest of the section stands on its own.
      () => {},
    );
    return () => {
      live = false;
    };
  }, [client, environmentId, agentId]);

  const set = async (enabled: boolean) => {
    if (!client) return;
    setBusy(true);
    setError(null);
    try {
      setAutostart(await wideningCaller(client).call<Autostart>("daemon.autostart_set", { enabled }));
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  return <UnattendedView keepAwake={keepAwake} autostart={autostart} busy={busy || !!disabled} error={error} onSet={(enabled) => void set(enabled)} />;
}
