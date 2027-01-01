// The Extensions window's Plugins, Skills, Marketplaces and Trust tabs: plugin marketplaces to
// browse, the marketplaces themselves, what is installed, and offers from the selected
// environment's project. It talks to the daemon's
// plugins.* methods and installs nothing: the install flow comes later.
// State, loads and actions are in pluginsState.ts and pluginsActions.ts; the views in PluginsBody.tsx.

import { Search, X } from "lucide-react";
import type { SuggestedMarketplace } from "@imperium/protocol";
import { useEffect, useRef } from "react";
import { InExtensions, type ExtensionSlot } from "../connectors/extensionSlot";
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
function PluginsToolbar({ s, section }: { s: PluginsState; section: PluginsSection }) {
  const { tab, query, installed, idBase, searchRef, returnTo } = s;
  // Marketplaces and Trust have neither inner tabs nor a search.
  if (section === "marketplaces" || section === "trust") return null;
  return (
    <div className="connectors-toolbar">
      {section === "plugins" && <Tabs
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
        ]}
      />}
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

/** The Extensions window's tabs that show plugins' state. */
export type PluginsSection = "plugins" | "skills" | "marketplaces" | "trust";

/** The plugin views of the selected environment. One instance serves all four tabs. */
export function PluginsPanel({
  client,
  environment,
  environmentName = null,
  section,
  onSection,
  slot,
  autoFocus = false,
  initialTab = "browse",
}: {
  client: DaemonClient | null;
  /** The selected environment's id: whose installed plugins and project offers to show. */
  environment: string | null;
  /** The selected environment name, for the on/off scope. */
  environmentName?: string | null;
  section: PluginsSection;
  /** A view asked for another tab (browse from Skills, a suggested marketplace's review). */
  onSection: (section: PluginsSection) => void;
  slot: ExtensionSlot;
  autoFocus?: boolean;
  initialTab?: "installed" | "browse";
}) {
  const s = usePluginsState(client, environment, section === "marketplaces" ? "marketplaces" : section === "plugins" ? initialTab : "installed");
  usePluginsFocus(s, autoFocus);

  // The window's tab chooses the view; leaving one drops its detail and trust view, as before.
  const shownSection = useRef(section);
  useEffect(() => {
    if (shownSection.current === section) return;
    shownSection.current = section;
    s.returnTo.current = null;
    s.setDetail(null);
    s.setTrust(null);
    s.setNotes([]);
    s.setTold(null);
    if (section === "marketplaces") s.setTab("marketplaces");
    else if (section !== "plugins") s.setTab("installed");
    else if (s.tab === "marketplaces") s.setTab("browse");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [section]);
  // And a view that changes the plugins' tab itself moves the window's tab with it.
  const shownTab = useRef(s.tab);
  useEffect(() => {
    if (shownTab.current === s.tab) return;
    shownTab.current = s.tab;
    if (s.tab === "marketplaces") onSection("marketplaces");
    else if (section === "marketplaces" || (s.tab === "browse" && section !== "plugins")) onSection("plugins");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [s.tab]);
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
    <InExtensions
      slot={slot}
      onKeyDown={onKeyDown}
      notice={
        <>
          <PluginsNotices s={s} onUndo={(change) => void actions.inst.undo(change)} />
          <PluginsToolbar s={s} section={section} />
        </>
      }
    >
      <div ref={s.bodyRef} className="connectors-body" {...tabPanelProps(s.idBase, s.tab)}>
        <PluginsBody s={s} a={actions} only={section === "skills" || section === "trust" ? section : undefined} connected={client !== null} server={client?.daemon?.server === true} environmentName={environmentName} />
      </div>
    </InExtensions>
  );
}
