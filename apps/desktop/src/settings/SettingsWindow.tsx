// The Settings window: a sidebar of sections and the selected section's settings, with search
// across all of them. App settings (appearance, chat, notifications, startup, panels) are kept
// in local files by the app; daemon settings (models, runtimes, tools, and the rest) are read
// and written through the daemon's config.describe / config.set into its config file. Both
// persist across versions.

import { Search, SlidersHorizontal } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import type { ConfigDescribeResult, ConfigEntry, ConfigSetResult, ModListResult } from "@imperium/protocol";
import { Badge, EmptyState, Notice, useConfirm } from "@imperium/ui";
import { matches, DialogNavGroup, DialogNavItem, Dialog } from "../components/Dialog";
import type { DaemonClient } from "@imperium/client";
import type { Daemon } from "../shared/DaemonControl";
import { addModelFolder } from "../panels/ModelSetup";
import type { AppSettings } from "./settings";
import type { Updates } from "../shared/UpdateControl";
import type { LayoutControls } from "./LayoutRows";
import { RestartNotice } from "./RestartNotice";
import { groupEntries } from "./configGroups";
import { FIELDS, type Field } from "./fields";
import { SETTINGS_SECTIONS, SERVERS_SECTION, SECTION_ICONS, OWN_CONTROL_PANES, paneEntries, paneLabel, paneOf, searchEntries, settingsPages, SETTINGS_PAGES, navKeyTarget } from "./sections";
import { FieldRow } from "./FieldRow";
import { ColourSettingRow } from "./ColourSettingRow";
import { PushToTalkRow } from "./PushToTalkRow";
import { WorkspacesRootRow } from "./WorkspacesRootRow";
import { DefaultProfileRow } from "./DefaultProfileRow";
import { HarnessCandidates } from "./HarnessCandidates";
import { PersonalityRow } from "./PersonalityRow";
import { VoiceRow } from "./VoiceRow";
import { ConfigRow } from "./ConfigRow";
import { serverRefusesSetting, userOnlySetting } from "./userOnlySettings";
import { wideningCaller } from "../daemon/userCall";
import type { Status } from "../shared/ConnectionBanner";
import { ServerReadOnly } from "./ServerReadOnly";
import { insideTauri } from "../daemon/connection";
import { UnsavedEditsContext, UnsavedEditsQuestion, useSettingsGuard } from "./unsavedEdits";
import { pendingNames, saveAll, sectionOf } from "./pendingEdits";
import { RUNTIMES, runtimeShown, useInstalledRuntimes } from "./runtimesPresent";
import { SettingsPageContext, type SettingsPageContextValue } from "./pages/context";
import { PAGE_BODIES } from "./pages";

export type SettingsWindowProps = {
  layoutControls: LayoutControls;
  settings: AppSettings;
  onChange: (settings: AppSettings) => void;
  updates: Updates | null;
  daemon: Daemon | null;
  client: DaemonClient | null;
  selectedServer?: string | null;
  serverStatus?: Status;
  onSelectServer?: (name: string | null) => Promise<void>;
  mods: ModListResult | null;
  panels: { id: string; title: string }[];
  hidden: string[];
  /** Panels that are in windows of their own. */
  detached: string[];
  onTogglePanel: (id: string, open: boolean) => void;
  onDock: (id: string) => void;
  /** Opens the Extensions window over this one. */
  onOpenExtensions: () => void;
  /** Opens the model configuration dialog (local models and model-table rows). */
  onOpenModels: () => void;
  /** Closes Settings and starts the first-run tour again. */
  onStartTour: () => void;
  /** The model folders changed: refresh the model lists. */
  onModelsChanged?: () => void;
  /** The install dialog installed a mod: list the mods again. */
  onModsChanged?: () => void;
  onResetLayout: () => void;
  onClose: () => void;
  /** A section to show, as asked for (by the command palette); each new request switches to it. */
  request?: { section: string } | null;
};

export function SettingsWindow(props: SettingsWindowProps) {
  const { settings, onChange, client, onClose } = props;
  const [section, setSection] = useState(props.request?.section ?? "general");
  const [query, setQuery] = useState("");
  // A section asked for by name is scrolled to within its page.
  const [anchor, setAnchor] = useState<string | null>(props.request?.section ?? null);
  const scrollToAnchor = useCallback((node: HTMLDivElement | null) => node?.scrollIntoView?.({ block: "start" }), []);

  useEffect(() => {
    if (!props.request) return;
    setAnchor(props.request.section);
    setSection(props.request.section);
    setQuery("");
  }, [props.request]);
  // Drafts not saved yet (S-06): the panes that hold one stay mounted, and closing asks first.
  const guard = useSettingsGuard(partsOf(section), onClose, (pane) => {
    setAnchor(pane);
    setSection(pane);
    setQuery("");
  });
  const { edits, visited } = guard;
  // The draft panes keep the connection they loaded with while they hold drafts, so a disconnect
  // or a restart does not unmount them and lose the drafts (they are saved on the current
  // one); with no drafts they follow the current connection.
  const daemonName = props.selectedServer ?? null;
  const [pane, setPane] = useState({ client, daemonName });
  const paneClient = pane.client;
  useEffect(() => {
    if (client && (!guard.dirty || !paneClient)) setPane({ client, daemonName });
  }, [client, daemonName, guard.dirty, paneClient]);
  // A draft made for one daemon is never saved on another: its old connection then refuses it.
  const saveClient = client && daemonName === pane.daemonName ? client : paneClient;
  // Restart now with drafts: save them first, or keep editing.
  const [restartQuestion, confirmRestart] = useConfirm();
  const saveBeforeRestart = async (): Promise<boolean> => {
    if (!guard.dirty) return true;
    const yes = await confirmRestart({
      title: "Save changes before restarting?",
      body: `${pendingNames(edits)} ${Object.keys(edits).length > 1 ? "have" : "has"} changes that are not saved. Save them, then restart imperium-core.`,
      confirmLabel: "Save and restart",
    });
    if (!yes) return false;
    const failed = await saveAll(edits);
    if (failed.length === 0) return true;
    setAnchor(sectionOf(failed[0]));
    setSection(sectionOf(failed[0]));
    setQuery("");
    return false;
  };

  // The settings of the daemon they were read from: after a switch they are not shown, so a value
  // half typed for one daemon is dropped and never saved on the next.
  const [described, setDescribed] = useState<{ daemonName: string | null; result: ConfigDescribeResult } | null>(null);
  const config = described !== null && described.daemonName === daemonName ? described.result : null;
  const [configError, setConfigError] = useState<string | null>(null);
  const [needsRestart, setNeedsRestart] = useState(false);

  const loadConfig = useCallback(() => {
    if (!client) return;
    client
      .call<ConfigDescribeResult>("config.describe", {})
      .then((result) => setDescribed({ daemonName, result }))
      .catch((error: unknown) => setConfigError(String(error instanceof Error ? error.message : error)));
  }, [client, daemonName]);
  useEffect(loadConfig, [loadConfig]);

  /** Picks a folder of models and adds it to `models.folders` (scanned at once). */
  const addFolder = async () => {
    if (!client) return;
    setConfigError(null);
    try {
      if (!(await addModelFolder(client))) return;
      loadConfig();
      props.onModelsChanged?.();
    } catch (error) {
      setConfigError(String(error instanceof Error ? error.message : error));
    }
  };

  const present = useMemo(() => new Set((config?.entries ?? []).map(paneOf)), [config]);
  const installedRuntimes = useInstalledRuntimes(client);
  const pages = settingsPages((part) => {
    if (part === SERVERS_SECTION.id) return insideTauri();
    // A runtime's section is in the sidebar while it is installed or has a key the user set, and
    // while it is the one asked for.
    const runtime = RUNTIMES.find((each) => each.pane === part);
    if (runtime) return part === section || runtimeShown(runtime, installedRuntimes, config?.entries ?? []);
    // Models has controls of its own (add a model, set up a runtime, the benchmark), so it is
    // listed with no daemon setting of its own too.
    return !part.startsWith("config:") || part === "config:models" || !config || present.has(part);
  });
  const page = pages.find((candidate) => candidate.parts.includes(section)) ?? pages[0];

  const openSection = (next: string) => {
    setAnchor(next);
    setSection(next);
    setQuery("");
  };

  const set = <K extends keyof AppSettings>(key: K, value: AppSettings[K]) => {
    onChange({ ...settings, [key]: value });
  };

  const setConfigValue = async (key: string, value: unknown): Promise<void> => {
    if (!client) return;
    setConfigError(null);
    try {
      // Every setting but the few an agent may set is the user's own to change: the daemon
      // answers them only on the app's own connection (`runtime_user_call`), not the webview's; a
      // server answers most of them on this window's (`wideningCaller`).
      const result = userOnlySetting(key)
        ? await wideningCaller(client).call<ConfigSetResult>("config.set", { key, value })
        : await client.call<ConfigSetResult>("config.set", { key, value });
      setDescribed((current) =>
        current && current.daemonName === daemonName
          ? { daemonName, result: { ...current.result, entries: current.result.entries.map((entry) => (entry.key === key ? result.entry : entry)) } }
          : current,
      );
      if (result.restart) setNeedsRestart(true);
      if (result.overridden) setConfigError(`${result.entry.label} is set by an environment variable, a project file, or the model configuration, which wins over this change.`);
    } catch (error) {
      setConfigError(String(error instanceof Error ? error.message : error));
    }
  };

  const fieldRows = (fields: Field[]) =>
    fields.map((field) =>
      field.key === "pushToTalkKey" ? (
        <PushToTalkRow key={field.key} field={field} settings={settings} onChange={onChange} />
      ) : field.control.type === "colours" ? (
        <ColourSettingRow key={field.key} field={field} settings={settings} onChange={onChange} />
      ) : (
        <FieldRow key={field.key} field={field} value={settings[field.key]} onChange={set} />
      ),
    );
  const onServer = client?.daemon?.server === true;
  const readOnly = (entry: ConfigEntry) => onServer && serverRefusesSetting(entry.key);
  const configRow = (entry: ConfigEntry) =>
    readOnly(entry) ? (
      <ConfigRow key={entry.key} entry={entry} server readOnly disabled={false} onSet={setConfigValue} />
    ) : entry.key === "policy.personality" && client ? (
      <PersonalityRow
        key={entry.key}
        entry={entry}
        voice={config?.entries.find((other) => other.key === "voice.speak.personality_voice")}
        engine={String(config?.entries.find((other) => other.key === "voice.speak.engine")?.value ?? "auto")}
        client={client}
        onSet={setConfigValue}
      />
    ) : (entry.key === "harness.select" || entry.key === "profile.select") && client ? (
      <Fragment key={entry.key}>
        <DefaultProfileRow entry={entry} client={client} onSet={setConfigValue} />
        <HarnessCandidates client={client} />
      </Fragment>
    ) : entry.key === "workspaces.root" && client ? (
      <WorkspacesRootRow key={entry.key} entry={entry} client={client} onSet={setConfigValue} />
    ) : entry.key === "voice.speak.voice" && client ? (
      <VoiceRow key={entry.key} entry={entry} engine={String(config?.entries.find((other) => other.key === "voice.speak.engine")?.value ?? "auto")} client={client} onSet={setConfigValue} />
    ) : (
      <ConfigRow key={entry.key} entry={entry} server={onServer} disabled={!client} onSet={setConfigValue} />
    );
  // A daemon that knows `profile.*` lists the old names too: show each setting once.
  const renamed = (entry: ConfigEntry) =>
    (entry.key === "harness.select" || entry.key === "harness.offered") && config?.entries.some((other) => other.key.startsWith("profile."));
  // The personality row shows this one.
  const onPersonalityRow = (entry: ConfigEntry) =>
    client !== null && entry.key === "voice.speak.personality_voice" && config?.entries.some((other) => other.key === "policy.personality") === true;
  const configRows = (entries: ConfigEntry[]) => entries.filter((entry) => !renamed(entry) && !onPersonalityRow(entry)).map(configRow);
  /** A pane's daemon settings under their sub-headings (S-19). */
  const groupedRows = (pane: string, keep: (key: string) => boolean = () => true) => {
    const entries = paneEntries(config?.entries ?? [], pane).filter((entry) => keep(entry.key));
    return (
      <>
        {entries.some(readOnly) && <ServerReadOnly />}
        {groupEntries(entries, paneLabel(pane)).map((group) =>
          group.heading === null ? (
            <Fragment key="rows">{configRows(group.entries)}</Fragment>
          ) : (
            <section key={group.heading} className="settings-section" aria-label={group.heading}>
              <h3 className="settings-subhead">{group.heading}</h3>
              {configRows(group.entries)}
            </section>
          ),
        )}
      </>
    );
  };

  /** The daemon settings a pane with controls of its own shows below them. */
  const paneRows = (pane: string) => (config && !OWN_CONTROL_PANES.has(pane) ? groupedRows(pane) : null);

  const context: SettingsPageContextValue = {
    props,
    client,
    paneClient,
    saveClient,
    config,
    daemonName,
    settings,
    onChange,
    setConfigValue,
    groupedRows,
    paneRows,
    configRows,
    fieldRows,
    guard,
    reloadConfig: loadConfig,
    needsRestart: () => setNeedsRestart(true),
    addFolder,
    onServer,
    installedRuntimes,
    openSection,
  };

  const searchResults = (): ReactNode => {
    const fields = FIELDS.filter((field) => matches(query, field.label, field.description, field.section));
    const entries = searchEntries(config?.entries ?? [], query);
    if (fields.length + entries.length === 0) return <EmptyState title={`No settings match “${query}”.`} />;
    return (
      <>
        {fieldRows(fields)}
        {entries.some(readOnly) && <ServerReadOnly />}
        {configRows(entries)}
      </>
    );
  };

  // One list keyed by section, so a draft pane kept from another page stays mounted (hidden).
  const searching = query.trim() !== "";
  const onShow = searching ? [] : page.parts;
  const kept = paneClient ? [...visited].filter((id) => !onShow.includes(id)) : [];
  const parts = [...onShow, ...kept].map((id) => {
    const Body = PAGE_BODIES[id];
    const label = SETTINGS_SECTIONS.find((candidate) => candidate.id === id)?.label;
    return (
      <div key={id} className="settings-part" data-part={id} hidden={!onShow.includes(id)} ref={id === anchor && id !== page.parts[0] ? scrollToAnchor : undefined}>
        {label !== page.label && <h3 className="settings-part-title">{label}</h3>}
        {Body && <Body id={id} />}
      </div>
    );
  });

  const groups = [...new Set(pages.map((candidate) => candidate.group))];
  const title = searching ? "Search" : page.label;

  const nav = (
    // Arrow, Home and End move between the sections.
    <div
      className="settings-nav-keys"
      onKeyDown={(event) => {
        if (event.altKey || event.ctrlKey || event.metaKey) return;
        const items = [...event.currentTarget.querySelectorAll<HTMLButtonElement>(".settings-nav-item")];
        const index = items.findIndex((item) => item === event.target);
        const next = index < 0 ? null : navKeyTarget(event.key, index, items.length);
        if (next === null) return;
        event.preventDefault();
        items[next].focus();
      }}
    >
      <label className="search-field settings-search">
        <Search aria-hidden="true" />
        <input
          type="search"
          placeholder="Search settings"
          aria-label="Search settings"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          autoFocus
        />
      </label>
      {groups.map((group) => (
        <DialogNavGroup key={group} label={group}>
          {pages
            .filter((candidate) => candidate.group === group)
            .map((candidate) => {
              const [first] = candidate.parts;
              return (
                <DialogNavItem
                  key={candidate.label}
                  icon={SECTION_ICONS[first] ?? SlidersHorizontal}
                  active={candidate.label === page.label && !searching}
                  badges={Object.keys(edits).some((key) => candidate.parts.includes(sectionOf(key))) ? <Badge tone="warn">Unsaved</Badge> : undefined}
                  onClick={() => {
                    setAnchor(null);
                    setSection(first);
                    // Applied a frame or more after the click (a view transition): only the search that was
                    // there then ends, not one typed since.
                    setQuery((now) => (now === query ? "" : now));
                  }}
                >
                  {candidate.label}
                </DialogNavItem>
              );
            })}
        </DialogNavGroup>
      ))}
    </div>
  );

  const notice = (
    <>
      {guard.asking && (
        <UnsavedEditsQuestion edits={edits} busy={guard.saving} onKeep={guard.keepEditing} onDiscard={guard.discard} onSave={() => void guard.saveAndClose()} />
      )}
      {!client && guard.dirty && (
        <Notice tone="warn" title="Not connected">
          imperium-core is not connected. Your unsaved changes are kept; save them once it is back.
        </Notice>
      )}
      {needsRestart && <RestartNotice daemon={onServer ? null : props.daemon} beforeRestart={saveBeforeRestart} onRestarted={() => setNeedsRestart(false)} />}
      {configError && <Notice tone="danger">{configError}</Notice>}
    </>
  );

  return (
    <Dialog label="Settings" title={title} nav={nav} notice={notice} onClose={() => guard.requestClose()} onKeyDown={guard.onKeyDown}>
      {restartQuestion}
      <UnsavedEditsContext.Provider value={guard.report}>
        <SettingsPageContext.Provider value={context}>
          {searching && searchResults()}
          {parts}
        </SettingsPageContext.Provider>
      </UnsavedEditsContext.Provider>
    </Dialog>
  );
}

/** The sections of the page that shows `section`, comma-separated. */
function partsOf(section: string): string {
  return (SETTINGS_PAGES.find((page) => page.parts.includes(section))?.parts ?? [section]).join(",");
}
