// What the command palette's app commands are built from: the window's state as lists, and the
// handlers the panels and the title bar already use for the same actions.

import { sessionTitle } from "@imperium/client";

import { environmentOf, groupByProject } from "../../panels/NavigationPanels";
import { adjacentSession, listedIds } from "../../sessions/cycle";
import { getLayout } from "../../layout/state";
import { approvalCounts } from "../../sessions/approvals";
import { resolvedTheme } from "../../settings/settings";
import { insideTauri } from "../../daemon/connection";
import { SERVERS_SECTION, SETTINGS_SECTIONS } from "../../settings/sections";
import { PANELS } from "../panelCatalog";
import type { PanelSet } from "../panels/context";
import type { SessionActions } from "../sessions/useSessionActions";
import type { AppState } from "../useAppState";
import type { WorkspaceActions } from "../workspaceActions";

/** What the commands are built from. */
export type CommandCtx = {
  state: AppState;
  actions: SessionActions;
  workspace: WorkspaceActions;
  panels: PanelSet;
  openPanel: (id: string) => void;
  /** Goes to the first approval waiting, or says none is (the Approvals shortcut's action). */
  goToApprovals: () => void;
  startTour: () => void;
};

/** Opens the session a step from the open one, in the order the Projects panel lists them. */
export const cycleSession = ({ state, actions }: Pick<CommandCtx, "state" | "actions">) => (delta: 1 | -1) => {
  const { envs, store, sessionSort } = state;
  const open = store.allSessions.filter((s) => !s.summary.archived);
  const order = listedIds(groupByProject(open, envs.environments, sessionSort));
  const next = adjacentSession(order, store.selected, delta);
  if (next) actions.selectSession(next);
};

/** The panels as the palette lists them. A panel window's own copy of the layout state goes stale, so it reads where panels are from the shared layout. */
const panelRows = ({ state, panels }: CommandCtx) => {
  const layout = state.isDetached ? getLayout() : { hidden: state.layout.shape.hidden, detached: state.layout.detached };
  const modPanels = [...panels.leftPanels, ...panels.rightPanels].filter((p) => p.id.startsWith("mod:"));
  return [...PANELS.filter((p) => p.id !== "approvals" || state.data.approvals.length > 0), { id: "session", title: "Session" }, ...modPanels].map((p) => ({
    id: p.id,
    title: p.title,
    state: layout.detached[p.id] ? ("detached" as const) : layout.hidden.includes(p.id) ? ("closed" as const) : ("docked" as const),
    closable: p.id !== "session",
  }));
};

/** The window's state as the commands list it. */
export const commandListings = (ctx: CommandCtx) => {
  const { client, store, envs, data, updates } = ctx.state;
  const { session } = store;
  const { settings } = ctx.state.settingsModel;
  return {
    connected: !!client,
    sessions: store.allSessions.map((s) => ({
      id: s.summary.session_id,
      title: sessionTitle(s),
      environment: environmentOf(s, envs.environments)?.name ?? null,
      archived: s.summary.archived,
      pinned: s.summary.pinned,
    })),
    current: session && {
      id: session.summary.session_id,
      title: sessionTitle(session),
      model: session.summary.model,
      archived: session.summary.archived,
      imported: !!session.summary.imported_from,
      pinned: session.summary.pinned,
    },
    environments: envs.environments,
    models: data.modelTable?.models ?? [],
    localModels: data.localModels?.models ?? [],
    modelMarks: settings.modelMarks,
    panels: panelRows(ctx),
    approvalsWaiting: approvalCounts(data.approvals, store.sessions).waiting,
    // Saved servers belong to the desktop app; a browser preview has no such pane.
    settingsSections: insideTauri() ? SETTINGS_SECTIONS : SETTINGS_SECTIONS.filter(({ id }) => id !== SERVERS_SECTION.id),
    theme: resolvedTheme(settings.theme),
    canCheckUpdates: !!updates,
  };
};

/** What the session and environment commands run. */
const sessionHandlers = ({ state, actions, workspace }: CommandCtx) => {
  const { envs, store, overlays, failures } = state;
  const { newSessionView, selectSession, setSessionPinned, setSessionArchived, control, setModel } = actions;
  const { showEnvironment, envActions } = workspace;
  const { fail } = failures;
  return {
    newSession: (environmentId?: string) => {
      if (environmentId) envs.setEnvId(environmentId);
      newSessionView();
    },
    newEnvironment: () => overlays.setEnvWindow({ id: null }),
    showEnvironment: (id: string) => {
      showEnvironment(id);
      store.setSelected(null);
    },
    editEnvironment: envActions.onEdit,
    selectSession,
    setPinned: setSessionPinned,
    setArchived: setSessionArchived,
    compact: (id: string) => void control(id, { action: "compact" }).catch(fail("Could not compact the session")),
    setModel: (spec: string) => void setModel(spec).catch(fail("Could not change the model")),
    cycleSession: cycleSession({ state, actions }),
  };
};

/** What the window, panel and settings commands run. */
const windowHandlers = ({ state, openPanel, goToApprovals, startTour }: CommandCtx) => {
  const { layout, updates } = state;
  const { settings, updateSettings } = state.settingsModel;
  const { setSettingsRequest, setShowSettings, setShowConnectors, setShowPlugins, setModelDialog, openLocalModels, setShowModelBrowser } = state.overlays;
  return {
    openSettings: (section?: string) => {
      setSettingsRequest(section ? { section } : null);
      setShowSettings(true);
    },
    openConnectors: () => setShowConnectors(true),
    openPlugins: () => setShowPlugins(true),
    configureModels: () => setModelDialog({ tab: "table" }),
    openLocalModels,
    openModelBrowser: () => setShowModelBrowser(true),
    openPanel,
    goToApprovals,
    closePanel: layout.closePanel,
    detachPanel: layout.detach,
    dockPanel: layout.dock,
    toggleTheme: () => updateSettings({ ...settings, theme: resolvedTheme(settings.theme) === "dark" ? "light" : "dark" }),
    checkUpdates: () => updates?.check(),
    startTour,
  };
};

/** Everything `appCommands` takes: the listings and the handlers. */
export const appCommandContext = (ctx: CommandCtx) => ({ ...commandListings(ctx), ...sessionHandlers(ctx), ...windowHandlers(ctx) });
