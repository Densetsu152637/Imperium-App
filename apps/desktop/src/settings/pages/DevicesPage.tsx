// Settings → Devices: the phone, away from home and the machine pool.

import { EmptyState, Notice } from "@imperium/ui";
import { OWN_POOL_KEYS } from "../../pool/model";
import { PoolSection } from "../../pool/PoolSection";
import { RemoteSection } from "../RemoteSection";
import { paneOf } from "../sections";
import { useSettingsPage } from "./context";

export function RemotePage() {
  const { client } = useSettingsPage();
  return client ? <RemoteSection client={client} /> : <Notice tone="warn">Connect to the daemon first.</Notice>;
}

export function PoolPage() {
  const { client, config, setConfigValue, configRows } = useSettingsPage();
  if (!client) return <EmptyState title="Connect to imperium-core to use the machine pool." />;
  const entry = config?.entries.find((each) => each.key === "pool.worker.when");
  const limits = config?.entries.filter((each) => paneOf(each) === "pool" && !OWN_POOL_KEYS.has(each.key)) ?? [];
  return (
    <PoolSection
      client={client}
      when={entry && { value: entry.value, set: (value) => void setConfigValue(entry.key, value) }}
      rows={configRows(limits)}
    />
  );
}
