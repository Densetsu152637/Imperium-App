// The main window: the title bar, the windows and dialogs over the workspace, the notices in
// its corner, and the workspace itself.

import { CommandPalette } from "../../commands/CommandPalette";
import { environmentById } from "../../environments/byId";
import { PausedNotices } from "../../editor/lang/paused";
import { DownloadTray } from "../../models/downloads/DownloadTray";
import { ChangeSettingsContext, SettingsContext } from "../../settings/settings";
import { ConnectionBanner } from "../../shared/ConnectionBanner";
import { FailureToasts } from "../../shared/FailureToasts";
import type { WorkspaceView } from "../layout/workspaceView";
import { CloseGuard } from "../../editor/CloseGuard";
import type { AppModel } from "../useAppModel";
import { EnvironmentDialog, ModelDialogs, SessionDialogs } from "./Dialogs";
import { OverlayWindows } from "./OverlayWindows";
import { Titlebar } from "./Titlebar";
import { LayoutEditorBar, Workspace } from "./Workspace";

/** Draws the main window from the window's model and this render's view of the workspace. */
export function MainWindow({ app, view }: { app: AppModel; view: WorkspaceView }) {
  const { state, link, approvalsWaiting } = app;
  const { status, client, isDetached, confirmDialog } = state;
  const { settings, changeSettings } = state.settingsModel;
  const { failureToasts, dismissFailureToast } = state.failures;
  const { connect, selectServer, daemon, appRoot } = link;
  const { setSettingsRequest, setShowSettings } = state.overlays;
  const installedMods = (state.data.mods?.mods ?? []).map((mod) => mod.id);
  const environmentName = environmentById(state.envs.environments, state.envs.envId)?.name ?? null;
  return (
    <SettingsContext.Provider value={settings}>
      <ChangeSettingsContext.Provider value={changeSettings}>
        <div className="app" ref={appRoot} tabIndex={-1} data-narrow={state.fold.narrow ? "" : undefined}>
          <Titlebar state={state} view={view} approvalsWaiting={approvalsWaiting} environmentName={environmentName} startTour={app.tour.startTour} />
          <OverlayWindows app={app} environmentName={environmentName} installedMods={installedMods} />
          <CommandPalette detached={false} />
          <CloseGuard main />
          <SessionDialogs app={app} />
          <ModelDialogs app={app} />
          <EnvironmentDialog app={app} />
          {status.kind !== "connected" && (
            <ConnectionBanner
              status={status}
              onConnect={connect}
              daemon={daemon}
              onUseLocal={() => void selectServer(null)}
              onOpenServers={() => {
                setSettingsRequest({ section: "servers" });
                setShowSettings(true);
              }}
            />
          )}
          <FailureToasts toasts={failureToasts} onDismiss={dismissFailureToast}>
            {/* Every model download, wherever it started, until it ends (models/downloads). */}
            {!isDetached && <DownloadTray client={client} />}
            {!isDetached && <PausedNotices client={client} />}
          </FailureToasts>
          {confirmDialog}
          {state.overlays.editingLayout && <LayoutEditorBar app={app} />}
          <Workspace app={app} view={view} />
        </div>
      </ChangeSettingsContext.Provider>
    </SettingsContext.Provider>
  );
}
