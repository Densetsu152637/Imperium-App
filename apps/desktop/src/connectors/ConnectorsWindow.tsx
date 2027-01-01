// The Extensions window's Connectors tab: MCP servers, plugins, and skills, as a directory to browse and a list
// of what is installed. Servers are read and written through the daemon's mcp.* methods, which
// keep them in the user's config.toml; secret values go to the system keychain and are never
// shown again. The catalogue under Browse comes from the daemon (catalog/connectors.json, plus
// the user's own connectors.json), not from this file.

import { Search, X } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import type { McpServerInfo } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Notice } from "@imperium/ui";
import { InExtensions, type ExtensionSlot } from "./extensionSlot";
import { IconButton } from "../components/IconButton";
import { Tabs, tabPanelProps } from "../components/Tabs";
import { isAttachedDaemon, userCaller, wideningCaller } from "../daemon/userCall";
import { ConnectorContent, type Tab, type View } from "./ConnectorContent";
import { useConnectorActions, useConnectorInventory, useConnectorTest } from "./useConnectorInventory";

export function ConnectorsPanel({
  client,
  slot,
  autoFocus = false,
  initialTab = "installed",
  onManagePlugins,
  environment = null,
  installedOnly,
}: {
  client: DaemonClient | null;
  /** The selected environment's id: whose project agent files the Agents tab lists. */
  environment?: string | null;
  installedOnly?: "skills";
  slot: ExtensionSlot;
  /** Focus the search box as the view appears (as the window opens on it). */
  autoFocus?: boolean;
  initialTab?: Tab;
  /** Shows the Plugins tab (marketplaces and plugin browse). */
  onManagePlugins?: () => void;
}) {
  // A server refuses connector changes to every connection, so its views offer none; it takes the
  // switch of a plugin, which is a setting, on this window's own connection.
  const serverMode = client?.daemon?.server === true;
  const connectorCaller = client ? wideningCaller(client) : userCaller;
  const [tab, setTab] = useState<Tab>(initialTab);
  const [view, setView] = useState<View>({ kind: "list" });
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<string | null>(null);
  const inventory = useConnectorInventory(client);
  const actions = useConnectorActions(client, connectorCaller, inventory);
  const { installed, error, setError } = inventory;
  const { replaceServer, restartNeeded } = actions;
  const manualTest = useConnectorTest(client, connectorCaller, inventory);
  const idBase = useId();
  const bodyRef = useRef<HTMLDivElement>(null);

  // A new view (a form, the other tab) starts at its top, not where the last one was scrolled to.
  useEffect(() => {
    bodyRef.current?.closest(".dialog-body")?.scrollTo({ top: 0 });
  }, [tab, view.kind]);

  // Escape steps back from a form; from the list the dialog's own Escape closes the window.
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape" && view.kind !== "list") {
      event.preventDefault();
      setView({ kind: "list" });
    }
  };

  /** After a save: show it as installed and check that it starts. */
  const saved = (server: McpServerInfo) => {
    // The window may have moved to another daemon while this one saved.
    if (!client || !isAttachedDaemon(client)) return;
    replaceServer(server);
    setView({ kind: "list" });
    setTab("installed");
    if (server.config.enabled) void manualTest.test(server.name);
  };

  const installedCount = installed ? installed.servers.length + installed.plugins.length : null;
  return (
    <InExtensions
      slot={slot}
      onKeyDown={onKeyDown}
      notice={
        <>
          {restartNeeded && <Notice tone="info">Restart Imperium Core for plugin changes to apply to new sessions.</Notice>}
          {error && (
            <Notice tone="danger" action={<IconButton icon={X} label="Dismiss" size="sm" onClick={() => setError(null)} />}>
              {error}
            </Notice>
          )}
          <ConnectionTestNotice {...manualTest} />
          <ConnectorToolbar
            autoFocus={autoFocus}
            tab={tab}
            query={query}
            idBase={idBase}
            installedCount={installedCount}
            only={installedOnly}
            onTab={(selected) => {
              setTab(selected);
              setView({ kind: "list" });
            }}
            onQuery={setQuery}
          />
        </>
      }
    >
      <div ref={bodyRef} className="connectors-body" {...(!installedOnly ? tabPanelProps(idBase, tab) : {})}>
        <ConnectorContent
          client={client}
          caller={connectorCaller}
          serverMode={serverMode}
          environment={environment}
          view={view}
          tab={tab}
          query={query}
          category={category}
          setCategory={setCategory}
          setView={setView}
          setTab={setTab}
          saved={saved}
          inventory={inventory}
          actions={actions}
          manualTest={manualTest}
          onManagePlugins={onManagePlugins}
          only={installedOnly}
        />
      </div>
    </InExtensions>
  );
}

function ConnectorToolbar({ tab, query, idBase, installedCount, onTab, onQuery, autoFocus, only }: {
  autoFocus: boolean;
  only?: "skills";
  tab: Tab;
  query: string;
  idBase: string;
  installedCount: number | null;
  onTab: (tab: Tab) => void;
  onQuery: (query: string) => void;
}) {
  return (
    <div className="connectors-toolbar">
      {!only && (
        <Tabs
          label="Connector views"
          idBase={idBase}
          value={tab}
          onChange={(id) => onTab(id as Tab)}
          items={[
            { id: "installed", label: "Installed", badge: installedCount ?? undefined },
            { id: "browse", label: "Browse" },
            { id: "agents", label: "Agents" },
          ]}
        />
      )}
      <label className="search-field">
        <Search aria-hidden="true" />
        <input
          type="search"
          placeholder={only === "skills" ? "Search skills" : tab === "browse" ? "Search the directory" : tab === "agents" ? "Search agent files" : "Search installed"}
          value={query}
          onChange={(event) => onQuery(event.target.value)}
          aria-label={only === "skills" ? "Search skills" : "Search connectors"}
          autoFocus={autoFocus}
        />
      </label>
    </div>
  );
}


function ConnectionTestNotice({ result, dismiss }: Pick<ReturnType<typeof useConnectorTest>, "result" | "dismiss">) {
  if (!result) return null;
  const { name, status } = result;
  let label = "did not connect.";
  if (status.state === "connected") label = "succeeded.";
  if (status.sign_in === "needs_sign_in") label = "requires sign-in.";
  return (
    <Notice tone={status.state === "error" ? "danger" : "info"} action={<IconButton icon={X} label="Dismiss connection test" size="sm" onClick={dismiss} />}>
      Connection test for {name} {label} {status.error}
    </Notice>
  );
}
