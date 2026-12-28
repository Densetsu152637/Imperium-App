// Settings → Self-hosting: servers and the OpenAI-compatible API.

import { EmptyState, Notice } from "@imperium/ui";
import { ApiSection } from "../../components/ApiSection";
import { ServersSection } from "../ServersSection";
import { useSettingsPage } from "./context";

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
  if (!paneClient) return <EmptyState title="Connect to imperium-core to manage the API." />;
  if (client?.daemon?.server === true) return <Notice tone="info">The server operator manages the API and its Docker secret on the server.</Notice>;
  return <ApiSection client={paneClient} />;
}
