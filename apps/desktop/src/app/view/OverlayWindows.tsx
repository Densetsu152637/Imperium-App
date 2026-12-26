// The windows the title bar opens over the workspace: Connectors, Plugins and Settings.

import { ConnectorsWindow } from "../../connectors/ConnectorsWindow";
import { PluginsWindow } from "../../plugins/PluginsWindow";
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
  const { setShowSettings, setShowConnectors, setShowPlugins, setModelDialog, settingsRequest } = state.overlays;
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
      // These close Settings directly: SettingsWindow calls them only once its unsaved-edits guard
      // allows (useSettingsGuard: closeThen, discard, save and close), never before.
      onOpenConnectors={() => {
        setShowSettings(false);
        setShowConnectors(true);
      }}
      onOpenPlugins={() => {
        setShowSettings(false);
        setShowPlugins(true);
      }}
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

/** Connectors, Plugins and Settings, each while it is open. */
export function OverlayWindows(props: OverlayWindowsProps) {
  const { client, status } = props.app.state;
  const peerKey = status.kind === "connected" ? status.serverName ?? "local" : "offline";
  const { envId } = props.app.state.envs;
  const { showConnectors, setShowConnectors, showPlugins, setShowPlugins, showSettings } = props.app.state.overlays;
  return (
    <>
      {showConnectors && (
        <ConnectorsWindow
          key={peerKey}          client={client}
          environment={envId}
          onClose={() => setShowConnectors(false)}
          onManagePlugins={() => {
            setShowConnectors(false);
            setShowPlugins(true);
          }}
        />
      )}
      {showPlugins && <PluginsWindow key={peerKey} client={client} environment={envId} environmentName={props.environmentName} onClose={() => setShowPlugins(false)} />}
      {showSettings && <SettingsOverlay {...props} />}
    </>
  );
}
