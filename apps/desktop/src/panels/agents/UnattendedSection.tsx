// What an agent needs to run unattended: the daemon at login (with its switch) and a machine that
// stays awake.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import { Notice, Switch } from "@imperium/ui";

import { wideningCaller } from "../../daemon/userCall";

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
}: {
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
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function UnattendedSection({ client, disabled }: { client: DaemonClient | null; disabled?: boolean }) {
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

  return <UnattendedView autostart={autostart} busy={busy || !!disabled} error={error} onSet={(enabled) => void set(enabled)} />;
}
