// A window that shows one detached panel (`?panel=<id>`): it connects to the daemon itself but
// draws only that panel. The main window owns the layout; see shared/panelWindows.ts.

import { CommandPalette } from "../../commands/CommandPalette";
import { PanelWindow } from "../../layout/PanelWindow";
import { ChangeSettingsContext, SettingsContext } from "../../settings/settings";
import { ConnectionBanner } from "../../shared/ConnectionBanner";
import type { AppModel } from "../useAppModel";

/** Draws the panel `id` alone, with a banner while the daemon is away. */
export function DetachedWindow({ app, id }: { app: Pick<AppModel, "state" | "link" | "panels">; id: string }) {
  const { status } = app.state;
  const { settings, changeSettings } = app.state.settingsModel;
  return (
    <SettingsContext.Provider value={settings}>
      <ChangeSettingsContext.Provider value={changeSettings}>
        <div className="app app-panel" ref={app.link.appRoot} tabIndex={-1}>
          {status.kind !== "connected" && <ConnectionBanner status={status} onConnect={app.link.connect} daemon={null} onUseLocal={() => void app.link.selectServer(null)} />}
          <PanelWindow id={id} panel={app.panels.findPanel(id) ?? null} />
          <CommandPalette detached />
        </div>
      </ChangeSettingsContext.Provider>
    </SettingsContext.Provider>
  );
}
