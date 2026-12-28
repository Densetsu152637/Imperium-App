// Settings → Mods.

import { daemonKey } from "../../shared/ConnectionBanner";
import { ModsSection } from "../ModsSection";
import { useSettingsPage } from "./context";

export function ModsPage() {
  const { client, daemonName, settings, onChange, props } = useSettingsPage();
  return <ModsSection daemon={daemonKey({ serverName: daemonName })} server={client?.daemon?.server === true} mods={props.mods} settings={settings} onChange={onChange} client={client} onInstalled={props.onModsChanged} />;
}
