// The title bar: the sidebar toggle of a narrow window, the brand and what layout applies, the
// connection, the update control, the folded panels' menu, and the tool buttons.

import { useAccountButton } from "../../account/AccountButton";
import { RecordingIndicator } from "../../components/RecordingIndicator";
import { SpeakingAnnouncer } from "../../components/SpeakingAnnouncer";
import { PoolBadge } from "../../pool/PoolBadge";
import { RemoteIndicator } from "../../settings/RemoteIndicator";
import { Cpu, Package, PackageSearch, PanelLeft, PanelRight, Puzzle, Settings, Sparkles } from "lucide-react";

import { Badge, COPY } from "@imperium/ui";

import { formatShortcut } from "../../commands/registry";
import { IconButton } from "../../components/IconButton";
import { Menu } from "../../components/Menu";
import { RepoLayoutBadge } from "../../layout/RepoLayoutBadge";
import { usingRepoLayout } from "../../layout/shapes";
import { PANELS_ICON } from "../../settings/sections";
import { bindingFor } from "../../settings/shortcuts";
import { requestSettingsClose } from "../../settings/closeGuard";
import type { Status } from "../../shared/ConnectionBanner";
import { secretsNotice } from "../../shared/secretsNotice";
import { UpdateControl } from "../../shared/UpdateControl";
import { HelpMenu } from "../../tour/HelpMenu";
import type { WorkspaceView } from "../layout/workspaceView";
import type { AppState } from "../useAppState";
import { dragRegion, frameInEffect, TitlebarRoom, WindowControls } from "./WindowControls.tsx";

/** What the title bar shows of the window. */
export type TitlebarProps = {
  state: AppState;
  view: Pick<WorkspaceView, "navPanels" | "morePanels" | "openSheet">;
  approvalsWaiting: boolean;
  /** The selected environment's name, when there is one. */
  environmentName: string | null;
  startTour: () => void;
};

/** Why the panel editor cannot open in a narrow window, and what to do. */
const NARROW_LAYOUT_REASON = "Editing the layout needs a window at least 600 px wide. Widen the window, then try again.";

/**
 * Imperium Core under the one name every view gives it (the copy table) with its version, or how
 * the connection stands.
 */
const connectionText = (status: Status): string => {
  if (status.kind === "connected") return [COPY.core, status.client.daemon?.daemon.version].filter(Boolean).join(" ");
  return status.kind === "connecting" ? "Connecting…" : "Disconnected";
};

/** The buttons on the right: help, the model browser and dialog, connectors, plugins, the panel editor and Settings. */
function TitlebarTools({ state, startTour }: Pick<TitlebarProps, "state" | "startTour">) {
  const { status } = state;
  const { narrow } = state.fold;
  const { settings } = state.settingsModel;
  const { setSettingsRequest, setShowSettings, showSettings, showModelBrowser, setShowModelBrowser, localPageOpen, setModelDialog, openLocalModels } = state.overlays;
  const { showExtensions, setShowExtensions, editingLayout, setEditingLayout } = state.overlays;
  const { installedModal, setInstalledModal } = state.overlays;
  const account = useAccountButton(
    status.kind === "connected" ? status.client : null,
    (section) => {
      setSettingsRequest({ section });
      setShowSettings(true);
    },
    narrow,
  );
  const sayNarrow = () =>
    state.failures.setFailureToasts((all) => [
      ...all.filter((toast) => toast.id !== "layout:narrow").slice(-3),
      { id: "layout:narrow", tone: "info", durationMs: 5000, title: "The window is too narrow to edit the layout", body: NARROW_LAYOUT_REASON },
    ]);
  return (
    <div className="titlebar-tools">
      {account.button}
      {account.dialog}
      <HelpMenu extra={account.items} onTour={startTour} onSettings={(section) => { setSettingsRequest({ section }); setShowSettings(true); }} />
      <IconButton
        icon={PackageSearch}
        onClick={() => setShowModelBrowser((open) => !open)}
        aria-expanded={showModelBrowser}
        data-tour="models"
        label="Model browser"
        tooltip="Model browser: find and download models from Hugging Face"
      />
      <IconButton
        icon={Cpu}
        // Closes the page when it is shown; otherwise opens it, or moves an open model dialog to it.
        onClick={() => (localPageOpen ? setModelDialog(null) : openLocalModels())}
        aria-expanded={localPageOpen}
        label="Local models"
        tooltip="Local models: folders, downloads, the runtime, and each model's settings"
      />
      <IconButton
        icon={Sparkles}
        onClick={() => {
          setShowExtensions(false);
          setInstalledModal("skills");
        }}
        aria-haspopup="dialog"
        aria-expanded={installedModal === "skills"}
        label="Installed skills"
        tooltip="Installed skills"
      />
      <IconButton
        icon={Puzzle}
        onClick={() => {
          setShowExtensions(false);
          setInstalledModal("plugins");
        }}
        aria-haspopup="dialog"
        aria-expanded={installedModal === "plugins"}
        label="Installed plugins"
        tooltip="Installed plugins"
      />
      <IconButton
        icon={Package}
        onClick={() => {
          setShowExtensions(false);
          setInstalledModal("mods");
        }}
        aria-haspopup="dialog"
        aria-expanded={installedModal === "mods"}
        label="Installed mods"
        tooltip="Installed mods"
      />
      <IconButton
        icon={Puzzle}
        onClick={() => setShowExtensions((open) => !open)}
        aria-expanded={showExtensions}
        label="Extensions"
        tooltip="Extensions: connectors, plugins, skills and marketplaces"
      />
      {/* Below 600 px the editor cannot open; the button stays focusable (aria-disabled) so its
          reason is reachable by keyboard, and pressing it says the reason in words (F-11). */}
      <IconButton
        icon={PANELS_ICON}
        className="layout-toggle"
        onClick={() => (narrow ? sayNarrow() : setEditingLayout((editing) => !editing))}
        aria-pressed={editingLayout}
        aria-disabled={narrow || undefined}
        data-tour="layout"
        label="Edit layout"
        tooltip={narrow ? NARROW_LAYOUT_REASON : editingLayout ? "Done editing the layout (Esc)" : "Edit layout"}
      />
      <IconButton
        icon={Settings}
        onClick={() => (showSettings ? requestSettingsClose(() => setShowSettings(false)) : setShowSettings(true))}
        aria-expanded={showSettings}
        data-tour="settings"
        label="Settings"
        tooltip={`Settings (${formatShortcut(bindingFor(settings.shortcuts, "settings.toggle"))})`}
      />
    </div>
  );
}

/** The main window's title bar. */
export function Titlebar({ state, view, approvalsWaiting, environmentName, startTour }: TitlebarProps) {
  const { status, updates, layout } = state;
  const { envId } = state.envs;
  const { narrow, setSheet, sidebarButton } = state.fold;
  const { setSettingsRequest, setShowSettings } = state.overlays;
  const { navPanels, morePanels, openSheet } = view;
  // With Imperium's frame, the bar's empty parts drag the window (double-click maximises).
  const frame = frameInEffect();
  const drag = dragRegion(frame);
  return (
    <header className="titlebar" data-frame={frame ?? undefined} {...drag}>
      {navPanels.length > 0 && (
        <IconButton
          icon={PanelLeft}
          ref={sidebarButton}
          className="sidebar-toggle"
          onClick={() => setSheet(openSheet?.kind === "nav" ? null : { kind: "nav" })}
          aria-expanded={openSheet?.kind === "nav"}
          data-attention={approvalsWaiting ? "" : undefined}
          label={approvalsWaiting ? "Sidebar (approvals waiting)" : "Sidebar"}
          tooltip="Environments and sessions"
        />
      )}
      <strong className="brand" {...drag}>Imperium</strong>
      <RecordingIndicator />
      <SpeakingAnnouncer />
      {layout.projectLayout && (
        <Badge tone="accent" title={`${environmentName ?? "This environment"} uses its own layout; Settings → Panels switches back to the global one`}>
          Project layout
        </Badge>
      )}
      <RepoLayoutBadge state={layout.repoLayout} environment={envId} using={usingRepoLayout(layout.shapes, envId)} />
      <span className="muted connection" data-state={status.kind} {...drag}>
        {connectionText(status)}
        {status.kind === "connected" && status.client.daemon?.server === true && <Badge>Server</Badge>}
        {secretsNotice(status) && (
          <Badge tone="warn" title={secretsNotice(status) ?? undefined}>
            Secrets in a file
          </Badge>
        )}
      </span>
      <PoolBadge client={status.kind === "connected" ? status.client : null} />
      {status.kind === "connected" && <RemoteIndicator client={status.client} />}
      <span className="spacer" {...drag} />
      <UpdateControl updates={updates} onOpen={() => { setSettingsRequest({ section: "updates" }); setShowSettings(true); }} />
      {morePanels.length > 0 && (
        <Menu
          label="More panels"
          icon={PanelRight}
          className="more-panels"
          text={narrow ? undefined : "More panels"}
          items={morePanels.map((panel) => ({ label: panel.title, onSelect: () => setSheet({ kind: "panel", id: panel.id }) }))}
        />
      )}
      <TitlebarTools state={state} startTour={startTour} />
      {frame === "windows" && <WindowControls />}
      {frame !== null && <TitlebarRoom />}
    </header>
  );
}
