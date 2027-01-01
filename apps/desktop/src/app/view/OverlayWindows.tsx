// The windows the title bar opens over the workspace: Connectors, Plugins and Settings.

import { Package } from "lucide-react";
import { ExtensionsWindow } from "../../connectors/ExtensionsWindow";
import { Dialog } from "../../components/Dialog";
import { ModsSection } from "../../settings/ModsSection";
import { daemonKey } from "../../shared/ConnectionBanner";
import { SettingsWindow } from "../../settings/SettingsWindow";
import { layoutControls, resetAppliedLayout } from "../layout/presetActions";
import { PANELS } from "../panelCatalog";
import type { AppModel } from "../useAppModel";

/** What the overlay windows take of the window. */
export type OverlayWindowsProps = {
  app: Pick<AppModel, "state" | "link" | "workspace" | "tour">;
  /** The selected environment's name, when there is one. */
  environmentName: string | null;
  /** The ids of the mods installed. */
  installedMods: string[];
};

/** Settings, with what its sections change. */
function SettingsOverlay({ app, environmentName, installedMods }: OverlayWindowsProps) {
  const { state, link, workspace, tour } = app;
  const { client, updates, layout } = state;
  const { envId } = state.envs;
  const { settings, updateSettings } = state.settingsModel;
  const { setShowSettings, setShowExtensions, setModelDialog, settingsRequest } = state.overlays;
  return (
    <SettingsWindow
      settings={settings}
      onChange={updateSettings}
      updates={updates}
      daemon={link.daemon}
      client={client}
      selectedServer={state.status.serverName}
      serverStatus={state.status}
      onSelectServer={link.selectServer}
      mods={state.data.mods}
      panels={PANELS}
      hidden={layout.shape.hidden}
      detached={Object.keys(layout.detached)}
      onTogglePanel={layout.togglePanel}
      onDock={layout.dock}
      // Extensions opens over Settings, which stays: closing it returns there, to its button.
      onOpenExtensions={() => setShowExtensions(true)}
      // This closes Settings directly: SettingsWindow calls it only once its unsaved-edits guard
      // allows (useSettingsGuard: closeThen, discard, save and close), never before.
      onOpenModels={() => {
        setShowSettings(false);
        setModelDialog({ tab: "local" });
      }}
      onStartTour={tour.startTour}
      onModelsChanged={workspace.refreshModels}
      onModsChanged={workspace.reloadMods}
      onResetLayout={resetAppliedLayout({ layout, envId })}
      layoutControls={layoutControls({ layout, envId, environmentName, installedMods })}
      onClose={() => setShowSettings(false)}
      request={settingsRequest}
    />
  );
}

/** Settings and Extensions, each while it is open. */
export function OverlayWindows(props: OverlayWindowsProps) {
  const { client, status } = props.app.state;
  const peerKey = status.kind === "connected" ? status.serverName ?? "local" : "offline";
  const { envId } = props.app.state.envs;
  const { showExtensions, setShowExtensions, showSettings, installedModal, setInstalledModal } = props.app.state.overlays;
  const { state } = props.app;
  const { settings, updateSettings } = state.settingsModel;
  return (
    <>
      {showSettings && <SettingsOverlay {...props} />}
      {showExtensions && <ExtensionsWindow key={peerKey} client={client} environment={envId} environmentName={props.environmentName} onClose={() => setShowExtensions(false)} />}
      {(installedModal === "skills" || installedModal === "plugins") && (
        <ExtensionsWindow
          key={`${peerKey}-${installedModal}`}
          client={client}
          environment={envId}
          environmentName={props.environmentName}
          installedView={installedModal}
          onClose={() => setInstalledModal(null)}
        />
      )}
      {installedModal === "mods" && (
        <Dialog
          label="Installed mods"
          title={<span className="connectors-title"><Package aria-hidden="true" /> Installed mods</span>}
          onClose={() => setInstalledModal(null)}
        >
          <ModsSection
            daemon={daemonKey({ serverName: state.status.serverName })}
            server={client?.daemon?.server === true}
            mods={state.data.mods}
            settings={settings}
            onChange={updateSettings}
            client={client}
            onInstalled={() => props.app.workspace.reloadMods()}
          />
        </Dialog>
      )}
    </>
  );
}
