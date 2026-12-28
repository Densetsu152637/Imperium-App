// The Settings window: a sidebar of sections and the selected section's settings, with search
// across all of them. App settings (appearance, chat, notifications, startup, panels) are kept
// in local files by the app; daemon settings (models, runtimes, tools, and the rest) are read
// and written through the daemon's config.describe / config.set into its config file. Both
// persist across versions.

import { Search, SlidersHorizontal } from "lucide-react";
import { Fragment, useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import type { ConfigDescribeResult, ConfigEntry, ConfigSetResult, ModListResult } from "@imperium/protocol";
import { ApiSection } from "../components/ApiSection";
import { BenchmarkSection } from "../components/BenchmarkSection";
import { BudgetsSection } from "../components/BudgetsEditor";
import { Badge, EmptyState, Notice, useConfirm } from "@imperium/ui";
import { LoadingState } from "../components/LoadingState";
import { matches, DialogNavGroup, DialogNavItem, Dialog } from "../components/Dialog";
import { ShortcutsSection } from "../components/ShortcutsSection";
import type { DaemonClient } from "@imperium/client";
import { type Daemon, DaemonSettings } from "../shared/DaemonControl";
import { addModelFolder } from "../panels/ModelSetup";
import { DEFAULT_SETTINGS, type AppSettings } from "./settings";
import { choosePttKey, chordFromEvent, pttChord, pttEvent, setCapturing } from "./shortcuts";
import { formatShortcut } from "../commands/registry";
import { Row } from "../components/SettingsRow";
import { Kbd } from "../components/Kbd";
import { type Updates, UpdateSettings } from "../shared/UpdateControl";
import { type LayoutControls } from "./LayoutRows";
import { ConnectorsHead, ModelsHead, NotificationExtras, PanelsPane } from "./AppPanes";
import { RestartNotice } from "./RestartNotice";
import { groupEntries } from "./configGroups";
import { FIELDS, type Field } from "./fields";
import { SETTINGS_SECTIONS, SERVERS_SECTION, SECTION_ICONS, OWN_CONTROL_PANES, paneEntries, paneLabel, paneOf, searchEntries, settingsPages, SETTINGS_PAGES } from "./sections";
import { WorktreeLocationNotice } from "./WorktreeLocationNotice";
import { BrowserSitesCard } from "./BrowserSitesCard";
import { LocalSearchCard } from "./LocalSearchCard";
import { EscalationCard } from "./EscalationCard";
import { CasCard } from "./CasCard";
import { PackUpdates } from "./PackUpdates";
import { FieldRow } from "./FieldRow";
import { WorkspacesRootRow } from "./WorkspacesRootRow";
import { DefaultProfileRow } from "./DefaultProfileRow";
import { HarnessCandidates } from "./HarnessCandidates";
import { PersonalityRow } from "./PersonalityRow";
import { ConfigRow } from "./ConfigRow";
import { serverRefusesSetting, userOnlySetting } from "./userOnlySettings";
import { wideningCaller } from "../daemon/userCall";
import { ModsSection } from "./ModsSection";
import { AgentChangesSection } from "./AgentChangesSection";
import { VoiceConsents } from "./VoiceConsents";
import { VoiceRow } from "./VoiceRow";
import { PermissionsPane } from "./permissions/PermissionsPane";
import { DataSection } from "./DataSection";
import { RemoteSection } from "./RemoteSection";
import { CloudSection } from "./CloudSection";
import { TeamSection } from "./TeamSection";
import { AboutSection } from "./AboutSection";
import { EditorSection } from "./EditorSection.tsx";
import { daemonKey, type Status } from "../shared/ConnectionBanner";
import { ServerReadOnly } from "./ServerReadOnly";
import { ServersSection } from "./ServersSection";
import { PoolSection } from "../pool/PoolSection";
import { OWN_POOL_KEYS } from "../pool/model";
import { insideTauri } from "../daemon/connection";
import { DRAFT_PANES, UnsavedEditsContext, UnsavedEditsQuestion, useSettingsGuard } from "./unsavedEdits";
import { pendingNames, saveAll, sectionOf } from "./pendingEdits";

type Props = {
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

export function SettingsWindow(props: Props) {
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
  const pages = settingsPages((part) => {
    if (part === SERVERS_SECTION.id) return insideTauri();
    return !part.startsWith("config:") || !config || present.has(part);
  });
  const page = pages.find((candidate) => candidate.parts.includes(section)) ?? pages[0];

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

  /** A pane that edits a draft (Permissions, Budgets, API); kept mounted once opened. */
  const draftPane = (id: string): ReactNode => {
    if (!paneClient) return null;
    if (id === "permissions")
      return (
        <PermissionsPane
          client={paneClient}
          saveOn={saveClient}
          ruleRows={config && groupedRows("permissions", (key) => !key.startsWith("permissions.auto."))}
          autoRows={config && groupedRows("permissions", (key) => key.startsWith("permissions.auto."))}
        />
      );
    if (id === "budgets")
      return (
        <>
          <BudgetsSection client={paneClient} saveOn={saveClient} />
          {paneRows("budgets")}
        </>
      );
    if (client?.daemon?.server === true) {
      return <Notice tone="info">The server operator manages the API and its Docker secret on the server.</Notice>;
    }
    return <ApiSection client={paneClient} />;
  };
  const partBody = (id: string): ReactNode => {
    if (id.startsWith("config:")) {
      const name = id.slice("config:".length);
      if (!client) return <EmptyState title="Connect to imperium-core to change these settings." />;
      if (!config) return <LoadingState />;
      const rows = groupedRows(id);
      if (name === "agents") {
        const cas = config.entries.find((entry) => entry.key === "tools.cas.enabled");
        return (
          <>
            <EscalationCard
              client={client}
              profile={String(config.entries.find((entry) => entry.key === "escalation.profile")?.value ?? "")}
              onWritten={(restart) => {
                if (restart) setNeedsRestart(true);
                void loadConfig();
              }}
            />
            {rows}
            <CasCard client={client} setting={JSON.stringify(cas?.value)} />
          </>
        );
      }
      if (name === "media")
        return (
          <>
            {rows}
            <VoiceConsents client={paneClient} />
          </>
        );
      if (name === "worktrees")
        return (
          <>
            <WorktreeLocationNotice client={client} onMoved={loadConfig} />
            {rows}
          </>
        );
      if (name === "web") {
        // The card is read again when a setting it shows changes.
        const search = config.entries.filter((entry) => /^web\.(search|search_fallback|local\..+)$/.test(entry.key));
        return (
          <>
            <LocalSearchCard client={client} settings={JSON.stringify(search.map((entry) => entry.value))} />
            {rows}
            <BrowserSitesCard client={client} />
          </>
        );
      }
      if (name === "workflow")
        return (
          <>
            {rows}
            <PackUpdates client={client} />
          </>
        );
      if (name !== "models") return rows;
      return (
        <>
          <ModelsHead onOpenModels={guard.closeThen(props.onOpenModels)} onAddFolder={onServer ? undefined : () => void addFolder()} />
          {rows}
          <BenchmarkSection client={client} />
        </>
      );
    }
    switch (id) {
      case "pool": {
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
      case "panels":
        return (
          <PanelsPane
            panels={props.panels}
            hidden={props.hidden}
            detached={props.detached}
            layoutControls={props.layoutControls}
            onTogglePanel={props.onTogglePanel}
            onDock={props.onDock}
            onResetLayout={props.onResetLayout}
          />
        );
      case "mods":
        return <ModsSection daemon={daemonKey({ serverName: daemonName })} server={client?.daemon?.server === true} mods={props.mods} settings={settings} onChange={onChange} client={client} onInstalled={props.onModsChanged} />;
      case "shortcuts":
        return <ShortcutsSection settings={settings} onChange={onChange} />;
      case "servers":
        return props.onSelectServer && (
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
      case "daemon":
        return (
          <>
            {fieldRows(FIELDS.filter((field) => field.section === "daemon"))}
            {props.daemon ? <DaemonSettings daemon={props.daemon} /> : <EmptyState title="imperium-core can be started, stopped and restarted here only in the desktop app." />}
            {paneRows("daemon")}
          </>
        );
      case "updates":
        return (
          <>
            {props.updates ? (
              <UpdateSettings updates={props.updates} settings={settings} onChange={onChange} />
            ) : (
              <EmptyState title="Updates are available in the desktop app." />
            )}
            {paneRows("updates")}
          </>
        );
      case "connectors":
        return (
          <>
            <ConnectorsHead onOpenExtensions={props.onOpenExtensions} />
            {paneRows("connectors")}
          </>
        );
      case "permissions":
        return <EmptyState title="Connect to imperium-core to change permissions." />;
      case "budgets":
        return <EmptyState title="Connect to imperium-core to manage budgets." />;
      case "cloud":
        return client ? <CloudSection client={client} /> : <EmptyState title="Connect to imperium-core to see Imperium Cloud." />;
      case "api":
        return <EmptyState title="Connect to imperium-core to manage the API." />;
      case "team":
        return client ? <TeamSection client={client} settings={settings} onChange={onChange} /> : <EmptyState title="Connect to imperium-core to use a team." />;
      case "agent-changes":
        return client ? (
          <AgentChangesSection client={client} onChanged={props.onModelsChanged} />
        ) : (
          <EmptyState title="Connect to imperium-core to see what agents changed." />
        );
      case "data":
        return (
          <>
            <DataSection userFile={config?.user_file ?? null} settings={settings} onChange={onChange} onResetLayout={props.onResetLayout} />
            {paneRows("data")}
          </>
        );
      case "editor":
        return (
          <>
            <EditorSection />
            {paneRows("editor")}
          </>
        );
      case "remote":
        return client ? <RemoteSection client={client} /> : <Notice tone="warn">Connect to the daemon first.</Notice>;
      case "about":
        return <AboutSection updates={props.updates} client={client} onStartTour={guard.closeThen(props.onStartTour)} />;
      default:
        return (
          <>
            {fieldRows(FIELDS.filter((field) => field.section === id))}
            {id === "notifications" && <NotificationExtras />}
            {id === "media" && <VoiceConsents client={paneClient} />}
          </>
        );
    }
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
    const label = SETTINGS_SECTIONS.find((candidate) => candidate.id === id)?.label;
    return (
      <div key={id} className="settings-part" data-part={id} hidden={!onShow.includes(id)} ref={id === anchor && id !== page.parts[0] ? scrollToAnchor : undefined}>
        {label !== page.label && <h3 className="settings-part-title">{label}</h3>}
        {DRAFT_PANES.has(id) && paneClient ? draftPane(id) : partBody(id)}
      </div>
    );
  });

  const groups = [...new Set(pages.map((candidate) => candidate.group))];
  const title = searching ? "Search" : page.label;

  const nav = (
    <>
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
    </>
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
        {searching && searchResults()}
        {parts}
      </UnsavedEditsContext.Provider>
    </Dialog>
  );
}

/** The sections of the page that shows `section`, comma-separated. */
function partsOf(section: string): string {
  return (SETTINGS_PAGES.find((page) => page.parts.includes(section))?.parts ?? [section]).join(",");
}

/**
 * The push-to-talk key: "Change" waits for the next key combination, as Settings → Keyboard does.
 * One that sending or a shortcut uses is refused with the holder named, and the saved key stays.
 */
function PushToTalkRow({ field, settings, onChange }: { field: Field; settings: AppSettings; onChange: (settings: AppSettings) => void }) {
  const [waiting, setWaiting] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const current = settings.pushToTalkKey;
  const chord = pttChord(current);

  const stop = useCallback(() => {
    setWaiting(false);
    setMessage(null);
  }, []);

  /** Saves a chord if it is free; otherwise says why and leaves the saved key alone. */
  const choose = useCallback(
    (next: string): boolean => {
      const choice = choosePttKey(settings.shortcuts, next, formatShortcut);
      if (!choice.ok) {
        setMessage(choice.error);
        return false;
      }
      onChange({ ...settings, pushToTalkKey: choice.value });
      setMessage(null);
      return true;
    },
    [settings, onChange],
  );

  useEffect(() => {
    if (!waiting) return;
    // The other shortcut handlers stand down while the key is being chosen.
    setCapturing(true);
    const onKey = (event: KeyboardEvent) => {
      // Tab moves on (leaving the button cancels); a key held down from before does not count.
      if (event.key === "Tab" && !event.ctrlKey && !event.metaKey && !event.altKey) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (event.key === "Escape" && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) {
        stop();
        return;
      }
      const next = chordFromEvent(pttEvent(event));
      if (!next) {
        // Only modifiers so far, unless AltGr is down: say why that cannot be the key.
        if (event.getModifierState("AltGraph") && !["Control", "Alt", "AltGraph", "Meta", "Shift"].includes(event.key)) {
          setMessage("AltGr combinations can't be used.");
        }
        return;
      }
      if (choose(next)) setWaiting(false);
    };
    window.addEventListener("keydown", onKey, true);
    window.addEventListener("blur", stop);
    return () => {
      window.removeEventListener("keydown", onKey, true);
      window.removeEventListener("blur", stop);
      setCapturing(false);
    };
  }, [waiting, choose, stop]);

  const reset =
    current === DEFAULT_SETTINGS.pushToTalkKey ? null : (
      <button
        className="ghost reset-link"
        onClick={() => {
          setWaiting(false);
          choose(pttChord(DEFAULT_SETTINGS.pushToTalkKey) ?? "");
        }}
        aria-label={`Reset ${field.label} to its default`}
      >
        Reset
      </button>
    );
  return (
    <>
      <Row label={field.label} description={field.description} badge={reset}>
        {waiting ? <Kbd>Press the new keys…</Kbd> : <Kbd>{chord ? formatShortcut(chord) : "Off (mic button only)"}</Kbd>}
        <button
          onBlur={stop}
          onClick={() => {
            setWaiting(!waiting);
            setMessage(null);
          }}
        >
          {waiting ? "Cancel" : "Change"}
        </button>
        {current !== "off" && (
          <button
            className="ghost"
            onClick={() => {
              stop();
              onChange({ ...settings, pushToTalkKey: "off" });
            }}
          >
            Turn off
          </button>
        )}
      </Row>
      {message && (
        <Notice tone="warn">
          {message}
          {waiting ? " Press another combination, or Esc." : ""}
        </Notice>
      )}
    </>
  );
}
