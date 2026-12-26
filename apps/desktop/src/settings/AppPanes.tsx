// The bodies of the Settings panes that are made of the app's own controls rather than daemon
// rows alone: Panels, Notifications' extras, Connectors, and the models pane's head.

import { FolderPlus, Plug, Puzzle, Volume2 } from "lucide-react";

import { Menu } from "../components/Menu";
import { Row } from "../components/SettingsRow";
import { Switch as Toggle } from "../components/Switch";
import { preview } from "../shared/notify";
import { LayoutRows, type LayoutControls } from "./LayoutRows";
import { TestNotificationRow } from "./TestNotificationRow";

/** Settings → Panels: one switch per panel, the layout presets, and Reset layout. */
export function PanelsPane({
  panels,
  hidden,
  detached,
  layoutControls,
  onTogglePanel,
  onDock,
  onResetLayout,
}: {
  panels: { id: string; title: string }[];
  hidden: string[];
  detached: string[];
  layoutControls: LayoutControls;
  onTogglePanel: (id: string, open: boolean) => void;
  onDock: (id: string) => void;
  onResetLayout: () => void;
}) {
  return (
    <>
      {panels.map((panel) => (
        <Row
          key={panel.id}
          label={panel.title}
          description={detached.includes(panel.id) ? "In its own window." : "Shown in the workspace. Close it from its × as well."}
        >
          {detached.includes(panel.id) && <button onClick={() => onDock(panel.id)}>Dock</button>}
          <Toggle checked={!hidden.includes(panel.id)} onChange={(open) => onTogglePanel(panel.id, open)} label={panel.title} />
        </Row>
      ))}
      <LayoutRows controls={layoutControls} />
      <Row label="Reset layout" description="Restore the default panels (Files starts closed) and sizes.">
        <button onClick={onResetLayout}>Reset</button>
      </Row>
    </>
  );
}

/** The rows under Settings → Notifications' switches: hear each sound, send a test notification. */
export function NotificationExtras() {
  return (
    <>
      <Row label="Try the sounds" description="Hear each chime; a failed turn uses the finish sound setting.">
        <Menu
          label="Play a sound"
          icon={Volume2}
          text="Play"
          items={[
            { label: "Approval", onSelect: () => preview("approval") },
            { label: "Finished", onSelect: () => preview("finished") },
            { label: "Failed", onSelect: () => preview("failed") },
          ]}
        />
      </Row>
      <TestNotificationRow />
    </>
  );
}

/** Settings → Connectors' head: the buttons that open the Connectors and Plugins windows. */
export function ConnectorsHead({ onOpenConnectors, onOpenPlugins }: { onOpenConnectors: () => void; onOpenPlugins: () => void }) {
  return (
    <>
      <Row
        label="Connectors"
        description="Browse and add MCP servers such as GitHub, a database, or web search; test, turn off, or remove them; and manage plugins and skills."
      >
        <button className="primary" onClick={onOpenConnectors}>
          <Plug aria-hidden="true" /> Open connectors
        </button>
      </Row>
      <Row label="Plugins" description="Add plugin marketplaces, browse the plugins they list, and see what your project suggests.">
        <button className="primary" onClick={onOpenPlugins}>
          <Puzzle aria-hidden="true" /> Open plugins
        </button>
      </Row>
    </>
  );
}

/** Settings → Models' head: the model configuration dialog and adding a model folder. */
export function ModelsHead({ onOpenModels, onAddFolder }: { onOpenModels: () => void; /** Absent on a server, whose folders this computer's picker does not show. */ onAddFolder?: () => void }) {
  return (
    <>
      <Row
        label="Model configuration"
        description="Context, memory, parallel slots and cache precision of each local model, and the rows of the model table. Saved in the app's settings file, which wins over your config file."
      >
        <button className="primary" onClick={onOpenModels}>
          Configure models
        </button>
      </Row>
      <Row
        label="Add a model folder"
        description={onAddFolder ? "Choose a folder of models to scan; it is added to Model folders below." : "Type the server's folder in Model folders below. The folder picker shows only this computer."}
      >
        {onAddFolder && (
          <button onClick={onAddFolder}>
            <FolderPlus aria-hidden="true" /> Add folder…
          </button>
        )}
      </Row>
    </>
  );
}
