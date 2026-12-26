// The Mods section: which mods are on, where trusted ones run, and the install dialog.

import { useState, useSyncExternalStore } from "react";
import type { ModListResult } from "@imperium/protocol";
import { installedByAgent, sourceLabel } from "./configChanges";
import { Badge, EmptyState, Notice } from "@imperium/ui";
import { Row } from "../components/SettingsRow";
import { Switch as Toggle } from "../components/Switch";
import { getFaults, subscribeFaults } from "../mods/faults";
import { getMainLoads, subscribeMainLoads } from "../mods/mainContext";
import { ModInstallDialog } from "./ModInstallDialog";
import type { Caller } from "./modInstall";
import { BUNDLED_ON_BY_DEFAULT, modEnabled, type AppSettings } from "./settings";

/** Mods the daemon found: installed ones and the nursery are on until turned off, other bundled ones are opt-in. */
export function ModsSection({
  mods,
  settings,
  onChange,
  client = null,
  server = false,
  daemon = "local",
  onInstalled = () => {},
}: {
  mods: ModListResult | null;
  settings: AppSettings;
  onChange: (settings: AppSettings) => void;
  /** The daemon client the install dialog inspects a source with. */
  client?: Caller | null;
  server?: boolean;
  /** Which daemon the window belongs to (`daemonKey`): a mod inspected for one is not installed on another. */
  daemon?: string;
  /** Called after the dialog installed a mod, to list the mods again. */
  onInstalled?: () => void;
}) {
  const faults = useSyncExternalStore(subscribeFaults, getFaults);
  const mainLoads = useSyncExternalStore(subscribeMainLoads, getMainLoads);
  const [installing, setInstalling] = useState(false);
  if (!mods) return <EmptyState title="Connect to imperium-core to see the mods it found." />;
  const toggle = (id: string, on: boolean) => onChange({ ...settings, enabledMods: { ...settings.enabledMods, [id]: on } });
  return (
    <>
      {installing ? (
        <ModInstallDialog key={daemon} client={client} server={server} onInstalled={onInstalled} onClose={() => setInstalling(false)} />
      ) : (
        <div className="row-actions">
          <button onClick={() => setInstalling(true)} disabled={!client}>
            Install a mod…
          </button>
        </div>
      )}
      {mods.mods.length === 0 && (
        <EmptyState title="No mods are installed." body="Put one in the mods folder of the Imperium config folder." />
      )}
      {mods.mods.map((mod) => {
        const panels = mod.panels.map((panel) => panel.title).join(", ") || "none";
        const permissions = mod.permissions.join(", ") || "none";
        const byAgent = installedByAgent(mod);
        const optIn = (mod.bundled && !BUNDLED_ON_BY_DEFAULT.includes(mod.id)) || byAgent || mod.opt_in;
        const from = mod.installed_from ? ` From ${sourceLabel(mod.installed_from)}.` : "";
        const commands = (mod.commands ?? []).map((command) => command.title).join(", ");
        const load = mainLoads[mod.id];
        const runsIn =
          load?.state === "running"
            ? " Runs in the app's own window (trusted)."
            : load?.state === "loading"
              ? " Being checked to run in the app's own window."
              : mod.main_context && !mod.trusted
                ? " Asks for the app's own window; runs sandboxed because you did not trust it."
                : "";
        return (
          <Row
            key={mod.id}
            label={`${mod.name}${mod.version ? ` ${mod.version}` : ""}`}
            badge={<Badge>{mod.bundled ? "bundled" : byAgent ? "installed by an agent" : "installed"}</Badge>}
            description={`Panels: ${panels}. Permissions: ${permissions}.${commands ? ` Commands: ${commands}.` : ""}${runsIn}${from}${mod.modified ? " Its files changed since you approved it (or the approvals could not be read), so it has no permissions and stays off." : ""}${optIn ? " Off until you turn it on." : ""}`}
          >
            <Toggle checked={modEnabled(settings, mod)} onChange={(on) => toggle(mod.id, on)} label={mod.name} />
          </Row>
        );
      })}
      {Object.entries(mainLoads).map(([id, load]) =>
        load.state === "refused" ? (
          <Notice key={`main|${id}`} tone="danger" title={`${id} was not loaded`}>
            {load.reason} It does not run until this is resolved; installing it again re-confirms it.
          </Notice>
        ) : null,
      )}
      {faults.map((fault) => (
        <Notice key={`${fault.modId}|${fault.at}|${fault.name}|${fault.reason}`} tone="warn">
          A behaviour of {fault.modId} was {fault.phase === "load" ? "refused" : "stopped"}: {fault.name} ({fault.reason}). The mod carries on without it.
        </Notice>
      ))}
      {mods.problems.map((problem) => (
        <Notice key={problem} tone="danger">
          Could not load {problem}
        </Notice>
      ))}
    </>
  );
}
