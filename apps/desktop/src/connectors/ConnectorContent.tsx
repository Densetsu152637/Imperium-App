import { Plug } from "lucide-react";
import { useMemo } from "react";
import type { CatalogServer, McpServerInfo } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { EmptyState } from "@imperium/ui";
import { AgentFilesView } from "../agentFiles/AgentFilesView";
import type { Caller } from "../daemon/userCall";
import { AddForm } from "./AddForm";
import { BrowseView } from "./BrowseView";
import { CustomForm } from "./CustomForm";
import { InstalledView } from "./InstalledView";
import { isLookupRow } from "./lookup";
import { LookupConnector } from "./LookupConnector";
import type { useConnectorActions, useConnectorInventory, useConnectorTest } from "./useConnectorInventory";

export type Tab = "installed" | "browse" | "agents";

export type View =
  | { kind: "list" }
  | { kind: "add"; entry: CatalogServer }
  | { kind: "custom"; editing: McpServerInfo | null };

export function ConnectorContent({
  client, caller, serverMode, environment, tab, view, query, category, setCategory, setView, setTab, saved,
  inventory: { installed, catalog, refresh },
  actions: { signIn, signOut, signInAddress, setSignInAddress, setEnabled, remove, setPluginEnabled },
  manualTest: { test, testing },
  onManagePlugins,
  only,
}: {
  client: DaemonClient | null;
  /** The connection that adds and changes connectors on this daemon. */
  caller: Caller;
  serverMode: boolean;
  environment: string | null;
  tab: Tab;
  view: View;
  query: string;
  category: string | null;
  setCategory: (category: string | null) => void;
  setView: (view: View) => void;
  setTab: (tab: Tab) => void;
  saved: (server: McpServerInfo) => void;
  inventory: ReturnType<typeof useConnectorInventory>;
  actions: ReturnType<typeof useConnectorActions>;
  manualTest: Pick<ReturnType<typeof useConnectorTest>, "test" | "testing">;
  onManagePlugins?: () => void;
  only?: "skills";
}) {
  const entries = catalog?.entries ?? [];
  const byId = useMemo(() => new Map(entries.map((entry) => [entry.id, entry])), [entries]);
  const added = useMemo(
    () => new Set((installed?.servers ?? []).flatMap((server) => (server.config.catalog ? [server.config.catalog] : []))),
    [installed],
  );

  if (!client) {
    return <EmptyState icon={Plug} title="Not connected" body="Connect to Imperium Core to manage connectors." />;
  }
  // A server takes no secrets from here, so an entry that needs one is not offered.
  if (view.kind === "add" && !(serverMode && view.entry.fields.some((field) => field.kind === "secret"))) {
    return (
      <AddForm
        entry={view.entry}
        caller={caller}
        taken={new Set(installed?.servers.map((s) => s.name))}
        onBack={() => setView({ kind: "list" })}
        onSaved={saved}
      />
    );
  }
  if (view.kind === "custom") {
    return (
      <CustomForm
        editing={view.editing}
        caller={caller}
        serverMode={serverMode}
        taken={new Set(installed?.servers.map((s) => s.name))}
        onBack={() => setView({ kind: "list" })}
        onSaved={saved}
      />
    );
  }
  if (tab === "agents") {
    return <AgentFilesView client={client} environment={environment} query={query} />;
  }
  if (tab === "browse") {
    return (
      <BrowseView
        entries={entries}
        serverMode={serverMode}
        query={query}
        category={category}
        onCategory={setCategory}
        added={added}
        onAdd={(entry) => setView({ kind: "add", entry })}
        onCustom={() => setView({ kind: "custom", editing: null })}
        loading={!catalog}
        problems={catalog?.problems ?? []}
        overrideFile={catalog?.override_file ?? null}
      />
    );
  }
  const lookup = installed?.servers.find(isLookupRow);
  return (
    <InstalledView
      builtin={
        lookup && <LookupConnector client={client} state={lookup.builtin_state ?? "unavailable"} serverMode={serverMode} onChanged={refresh} />
      }
      installed={installed}
      serverMode={serverMode}
      query={query}
      byId={byId}
      testing={testing}
      onTest={test}
      onSignIn={signIn}
      onSignOut={signOut}
      signInAddress={signInAddress}
      onDismissSignIn={() => setSignInAddress(null)}
      onEnable={setEnabled}
      onRemove={remove}
      onConfigure={(server) => setView({ kind: "custom", editing: server })}
      onBrowse={() => setTab("browse")}
      onCustom={() => setView({ kind: "custom", editing: null })}
      onPluginEnable={setPluginEnabled}
      onManagePlugins={onManagePlugins}
      only={only}
    />
  );
}
