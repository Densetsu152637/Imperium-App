// The panel editor's add/restore menu. It lists only panels available to this window.

import { Plus } from "lucide-react";

import { Menu, type MenuItem } from "../components/Menu";
import type { PanelSpec } from "./Columns";

/** Keyboard-accessible actions for restoring hidden panels into their saved places. */
export function PanelPicker({ panels, onRestore }: { panels: PanelSpec[]; onRestore: (id: string) => void }) {
  const items: MenuItem[] = panels.length
    ? panels.map((panel) => ({ label: `Restore ${panel.title}`, onSelect: () => onRestore(panel.id) }))
    : [{ label: "No hidden panels", disabled: true, onSelect: () => undefined }];
  return <Menu label="Add or restore panel" text="Add panel" icon={Plus} className="layout-panel-picker" items={items} />;
}
