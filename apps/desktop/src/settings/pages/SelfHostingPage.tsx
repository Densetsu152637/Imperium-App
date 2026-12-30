// Settings → Self-hosting: servers, the OpenAI-compatible API, pairing a computer of the machine
// pool, and a phone over your own network.

import { EmptyState, Notice } from "@imperium/ui";
import { ApiSection } from "../../components/ApiSection";
import { OWN_POOL_KEYS } from "../../pool/model";
import { PoolSection } from "../../pool/PoolSection";
import { paneEntries, paneOf } from "../sections";
import { ServersSection } from "../ServersSection";
import { useSettingsPage } from "./context";
import "../devices.css";

export function ServersPage() {
  const { props, guard } = useSettingsPage();
  if (!props.onSelectServer) return null;
  return (
    <ServersSection
      selected={props.selectedServer ?? null}
      status={props.serverStatus}
      onSelect={async (name) => {
        if (guard.dirty) {
          guard.closeThen(() => { void props.onSelectServer?.(name); })();
        } else {
          await props.onSelectServer?.(name);
        }
      }}
    />
  );
}

/** A draft pane: once it has a connection it keeps it while it holds unsaved changes. */
export function ApiPage() {
  const { client, paneClient } = useSettingsPage();
  const api = !paneClient ? (
    <EmptyState title="Connect to imperium-core to manage the API." />
  ) : client?.daemon?.server === true ? (
    <Notice tone="info">The server operator manages the API and its Docker secret on the server.</Notice>
  ) : (
    <ApiSection client={paneClient} />
  );
  return (
    <>
      {api}
      <PairComputer />
    </>
  );
}

function PairComputer() {
  const { client, config, setConfigValue, configRows } = useSettingsPage();
  if (!client) return null;
  const entry = config?.entries.find((each) => each.key === "pool.worker.when");
  const limits = config?.entries.filter((each) => paneOf(each) === "pool" && !OWN_POOL_KEYS.has(each.key)) ?? [];
  return (
    <PoolSection
      client={client}
      view="pairing"
      when={entry && { value: entry.value, set: (value) => void setConfigValue(entry.key, value) }}
      rows={configRows(limits)}
    />
  );
}

/** Whether one of the three keys of the phone's own listener is set. */
const isSet = (value: unknown) => value === true || (typeof value === "string" && value.trim() !== "");
const OWN_NETWORK_KEYS: readonly string[] = ["phone.bind", "phone.allow_lan", "phone.public_url"];

/** The `config:phone` part: the phone's own listener keys, drawn as this group only. */
export function OwnNetworkPhone() {
  const { config, configRows } = useSettingsPage();
  const entries = paneEntries(config?.entries ?? [], "config:phone");
  if (entries.length === 0) return null;
  const used = entries.some((each) => OWN_NETWORK_KEYS.includes(each.key) && isSet(each.value));
  return (
    <details className="self-hosting-network" open={used ? true : undefined}>
      <summary>Phone over your own network</summary>
      <p className="muted">Only needed when a phone reaches this computer without Imperium Cloud: on your own network, or through a proxy of yours.</p>
      {configRows(entries)}
    </details>
  );
}
