// Imperium Cloud and Team.

import { EmptyState } from "@imperium/ui";
import { CloudSection } from "../CloudSection";
import { TeamSection } from "../TeamSection";
import { useSettingsPage } from "./context";

export function CloudPage() {
  const { client, openSection } = useSettingsPage();
  return client ? <CloudSection client={client} onDevices={() => openSection("remote")} /> : <EmptyState title="Connect to imperium-core to see Imperium Cloud." />;
}

export function TeamPage() {
  const { client, settings, onChange } = useSettingsPage();
  return client ? <TeamSection client={client} settings={settings} onChange={onChange} /> : <EmptyState title="Connect to imperium-core to use a team." />;
}
