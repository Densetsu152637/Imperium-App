// The Extensions window: connectors, plugins, skills, plugin marketplaces and what you trust, one
// tab each. It draws over whatever opened it (Settings stays open under it).

import { Puzzle } from "lucide-react";
import { useId, useRef, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import { Dialog } from "../components/Dialog";
import { Tabs, tabPanelProps } from "../components/Tabs";
import { PluginsPanel } from "../plugins/PluginsWindow";
import { ConnectorsPanel } from "./ConnectorsWindow";
import type { ExtensionSlot } from "./extensionSlot";

export const EXTENSION_TABS = [
  { id: "connectors", label: "Connectors" },
  { id: "plugins", label: "Plugins" },
  { id: "skills", label: "Skills" },
  { id: "marketplaces", label: "Marketplaces" },
  { id: "trust", label: "Trust" },
] as const;

export type ExtensionsTab = (typeof EXTENSION_TABS)[number]["id"];

export function ExtensionsWindow({
  client,
  environment = null,
  environmentName = null,
  onClose,
  installedView,
}: {
  client: DaemonClient | null;
  environment?: string | null;
  environmentName?: string | null;
  onClose: () => void;
  installedView?: "skills" | "plugins";
}) {
  const [tab, setTab] = useState<ExtensionsTab>(installedView === "plugins" ? "plugins" : "connectors");
  // Only the view the window opens on takes focus into its search box.
  const [moved, setMoved] = useState(false);
  const show = (next: ExtensionsTab) => {
    setMoved(true);
    setTab(next);
  };
  const idBase = useId();
  const title = installedView === "skills" ? "Installed skills" : installedView === "plugins" ? "Installed plugins" : "Extensions";
  const [notices, setNotices] = useState<HTMLElement | null>(null);
  const keys = useRef<((event: KeyboardEvent) => void) | null>(null);
  const slot: ExtensionSlot = { notices, keys };

  return (
    <Dialog
      label={title}
      title={
        <span className="connectors-title">
          <Puzzle aria-hidden="true" /> {title}
        </span>
      }
      onClose={onClose}
      onKeyDown={(event) => keys.current?.(event)}
      notice={
        <>
          {!installedView && (
            <div className="connectors-toolbar">
              <Tabs label="Extension views" idBase={idBase} value={tab} onChange={(id) => show(id as ExtensionsTab)} items={[...EXTENSION_TABS]} />
            </div>
          )}
          <div ref={setNotices} />
        </>
      }
    >
      <div {...(!installedView ? tabPanelProps(idBase, tab) : {})}>
        {tab === "connectors" ? (
          <ConnectorsPanel client={client} environment={environment} slot={slot} autoFocus={!moved} onManagePlugins={() => show("plugins")} installedOnly={installedView === "skills" ? "skills" : undefined} />
        ) : (
          <PluginsPanel client={client} environment={environment} environmentName={environmentName} section={tab} onSection={show} slot={slot} initialTab={installedView === "plugins" ? "installed" : "browse"} />
        )}
      </div>
    </Dialog>
  );
}
