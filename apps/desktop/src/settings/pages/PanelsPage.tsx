// Settings → Panels.

import { PanelsPane } from "../AppPanes";
import { useSettingsPage } from "./context";

export function PanelsPage() {
  const { props } = useSettingsPage();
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
}
