// Sessions, Data and changes, Daemon, Connectors and GitHub.

import { EmptyState } from "@imperium/ui";
import { DaemonSettings } from "../../shared/DaemonControl";
import { AgentChangesSection } from "../AgentChangesSection";
import { ConnectorsHead } from "../AppPanes";
import { DataSection } from "../DataSection";
import { FIELDS } from "../fields";
import { configGate, useSettingsPage } from "./context";

/** A section that is daemon settings rows alone. */
export function ConfigPage({ id }: { id: string }) {
  const context = useSettingsPage();
  return configGate(context) ?? context.groupedRows(id);
}

export function DaemonPage() {
  const { props, fieldRows, paneRows } = useSettingsPage();
  return (
    <>
      {fieldRows(FIELDS.filter((field) => field.section === "daemon"))}
      {props.daemon ? <DaemonSettings daemon={props.daemon} /> : <EmptyState title="imperium-core can be started, stopped and restarted here only in the desktop app." />}
      {paneRows("daemon")}
    </>
  );
}

export function ConnectorsPage() {
  const { props, paneRows } = useSettingsPage();
  return (
    <>
      <ConnectorsHead onOpenExtensions={props.onOpenExtensions} />
      {paneRows("connectors")}
    </>
  );
}

export function DataPage() {
  const { config, settings, onChange, props, paneRows } = useSettingsPage();
  return (
    <>
      <DataSection userFile={config?.user_file ?? null} settings={settings} onChange={onChange} onResetLayout={props.onResetLayout} />
      {paneRows("data")}
    </>
  );
}

export function AgentChangesPage() {
  const { client, props } = useSettingsPage();
  return client ? (
    <AgentChangesSection client={client} onChanged={props.onModelsChanged} />
  ) : (
    <EmptyState title="Connect to imperium-core to see what agents changed." />
  );
}
