// The Plugins window: plugin marketplaces to browse, the marketplaces themselves, what is
// installed, and offers from the selected environment's project. A separate window from
// Connectors, which has its own Installed and Browse for MCP servers. It talks to the daemon's
// plugins.* methods and installs nothing: the install flow comes later.
// State, loads and actions are in pluginsState.ts and pluginsActions.ts; the views in PluginsBody.tsx.

import { Puzzle, Search, X } from "lucide-react";
import type { SuggestedMarketplace } from "@imperium/protocol";
import { Dialog } from "../components/Dialog";
import { Notice } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { Tabs, tabPanelProps } from "../components/Tabs";
import type { DaemonClient } from "@imperium/client";
import { PluginsBody, type BodyActions } from "./PluginsBody";
import { findQuery, reviewDraft } from "./model";
import { installedActions, marketplaceActions, trustActions } from "./pluginsActions";
import { usePluginsFocus, usePluginsLoad, usePluginsRunner, usePluginsState, type PluginsState, type PluginsTab } from "./pluginsState";

export type { PluginsTab } from "./pluginsState";

/** The tabs and the search box (always mounted, so arrowing between tabs never moves focus into it). */
function PluginsToolbar({ s }: { s: PluginsState }) {
  const { tab, query, installed, marketplaces, idBase, searchRef, returnTo } = s;
  return (
    <div className="connectors-toolbar">
      <Tabs
        label="Plugin views"
        idBase={idBase}
        value={tab}
        onChange={(id) => {
          returnTo.current = null;
          s.setTab(id as PluginsTab);
          s.setDetail(null);
          s.setTrust(null);
          s.setNotes([]);
          s.setTold(null);
        }}
        items={[
          { id: "installed", label: "Installed", badge: installed?.plugins.length },
          { id: "browse", label: "Browse" },
          { id: "marketplaces", label: "Marketplaces", badge: marketplaces?.length },
        ]}
      />
      {/* Always mounted, so arrowing between tabs never moves focus into it; hidden on Marketplaces, which has no search. */}
      <label className="search-field" hidden={tab === "marketplaces"}>
        <Search aria-hidden="true" />
        <input
          ref={searchRef}
          type="search"
          placeholder={tab === "installed" ? "Search installed" : "Search plugins"}
          value={query}
          onChange={(event) => s.setQuery(event.target.value)}
          aria-label="Search plugins"
        />
      </label>
    </div>
  );
}

/** The notices above the body: an error, and what the last action did (with Undo after an uninstall). */
function PluginsNotices({ s, onUndo }: { s: PluginsState; onUndo: (change: number) => void }) {
  const { error, told, busy } = s;
  return (
    <>
      {error && (
        <Notice tone="danger" action={<IconButton icon={X} label="Dismiss" size="sm" onClick={() => s.setError(null)} />}>
          {error}
        </Notice>
      )}
      {told && (
        <Notice
          tone={told.tone}
          action={
            told.undo !== undefined ? (
              <button className="small" disabled={busy !== null} onClick={() => onUndo(told.undo!)}>
                Undo
              </button>
            ) : (
              <IconButton icon={X} label="Dismiss" size="sm" onClick={() => s.setTold(null)} />
            )
          }
        >
          {told.text}
        </Notice>
      )}
    </>
  );
}

/** The plugins window of the selected environment. */
export function PluginsWindow({
  client,
  environment,
  environmentName = null,
  onClose,
  initialTab = "browse",
}: {
  client: DaemonClient | null;
  /** The selected environment's id: whose installed plugins and project offers to show. */
  environment: string | null;
  /** The selected environment name, for the on/off scope. */
  environmentName?: string | null;
  onClose: () => void;
  initialTab?: PluginsTab;
}) {
  const s = usePluginsState(client, environment, initialTab);
  usePluginsFocus(s);
  const runner = usePluginsRunner(s);
  usePluginsLoad(s);
  const trust = trustActions(s, runner);
  const actions: BodyActions = {
    market: marketplaceActions(s, runner),
    trust,
    inst: installedActions(s, runner),
    open: (id) => {
      s.returnTo.current = id;
      s.setDetail(id);
    },
    review: (offer: SuggestedMarketplace) => {
      s.setDraft(reviewDraft(offer));
      s.setTab("marketplaces");
    },
    find: (id) => {
      s.setQuery(findQuery(id));
      s.setMarketplace(null);
      s.setCategory(null);
      s.setDetail(null);
    },
  };

  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key === "Escape" && (s.trust || s.detail)) {
      event.preventDefault();
      if (s.trust) s.setTrust(null);
      else s.setDetail(null);
    }
  };

  return (
    <Dialog
      label="Plugins"
      title={
        <span className="connectors-title">
          <Puzzle aria-hidden="true" /> Plugins
        </span>
      }
      onClose={onClose}
      onKeyDown={onKeyDown}
      notice={
        <>
          <PluginsNotices s={s} onUndo={(change) => void actions.inst.undo(change)} />
          <PluginsToolbar s={s} />
        </>
      }
    >
      <div ref={s.bodyRef} className="connectors-body" {...tabPanelProps(s.idBase, s.tab)}>
        <PluginsBody s={s} a={actions} connected={client !== null} server={client?.daemon?.server === true} environmentName={environmentName} />
      </div>
    </Dialog>
  );
}
