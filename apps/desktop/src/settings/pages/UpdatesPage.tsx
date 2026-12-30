// Settings → Updates and about. The desktop app's own control edits `update.channel`, so the
// daemon's row of that key shows only where the app has no updater (a server, a browser).

import { EmptyState } from "@imperium/ui";
import { UpdateSettings } from "../../shared/UpdateControl";
import { AboutSection } from "../AboutSection";
import { useSettingsPage } from "./context";

export function UpdatesPage() {
  const { props, settings, onChange, config, groupedRows } = useSettingsPage();
  return (
    <>
      {props.updates ? (
        <UpdateSettings updates={props.updates} settings={settings} onChange={onChange} />
      ) : (
        <EmptyState title="Updates are available in the desktop app." />
      )}
      {config && groupedRows("updates", (key) => !props.updates || key !== "update.channel")}
    </>
  );
}

export function AboutPage() {
  const { props, client, guard } = useSettingsPage();
  return <AboutSection updates={props.updates} client={client} onStartTour={guard.closeThen(props.onStartTour)} />;
}
