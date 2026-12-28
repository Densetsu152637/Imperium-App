// Settings → Devices: this computer, away from home, the paired phones and your other computers.

import { EmptyState, Notice } from "@imperium/ui";
import { PoolSection } from "../../pool/PoolSection";
import { insideTauri } from "../../daemon/connection";
import { RemoteSection } from "../RemoteSection";
import { useSettingsPage } from "./context";

/** Self-hosting's first part is Servers, which only the desktop app has. */
const SELF_HOSTING = () => (insideTauri() ? "servers" : "api");

export function RemotePage() {
  const { client, config, openSection } = useSettingsPage();
  if (!client) return <Notice tone="warn">Connect to the daemon first.</Notice>;
  const bind = config?.entries.find((each) => each.key === "phone.bind")?.value;
  return <RemoteSection client={client} ownNetwork={typeof bind === "string" && bind.trim() !== ""} onSelfHosting={() => openSection(SELF_HOSTING())} />;
}

export function PoolPage() {
  const { client, openSection } = useSettingsPage();
  if (!client) return <EmptyState title="Connect to imperium-core to use the machine pool." />;
  return <PoolSection client={client} view="devices" onPair={() => openSection(SELF_HOSTING())} />;
}
