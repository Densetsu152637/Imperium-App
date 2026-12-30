// What the window hands to every section body (pages/*.tsx).

import { createContext, createElement, useContext, type ReactElement, type ReactNode } from "react";
import type { ConfigDescribeResult, ConfigEntry } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { EmptyState } from "@imperium/ui";
import { LoadingState } from "../../components/LoadingState";
import type { Field } from "../fields";
import type { Installed } from "../runtimesPresent";
import type { AppSettings } from "../settings";
import type { useSettingsGuard } from "../unsavedEdits";
import type { SettingsWindowProps } from "../SettingsWindow";

export type SettingsPageContextValue = {
  /** The window's own props, for the sections that act on the app (panels, mods, updates, …). */
  props: SettingsWindowProps;
  client: DaemonClient | null;
  /** The connection the draft panes loaded with (kept while they hold drafts). */
  paneClient: DaemonClient | null;
  saveClient: DaemonClient | null;
  config: ConfigDescribeResult | null;
  daemonName: string | null;
  settings: AppSettings;
  onChange: (settings: AppSettings) => void;
  setConfigValue: (key: string, value: unknown) => Promise<void>;
  /** A pane's daemon settings under their sub-headings. */
  groupedRows: (pane: string, keep?: (key: string) => boolean) => ReactElement;
  /** The daemon settings a pane with controls of its own shows below them. */
  paneRows: (pane: string) => ReactElement | null;
  configRows: (entries: ConfigEntry[]) => ReactNode;
  fieldRows: (fields: Field[]) => ReactNode;
  guard: ReturnType<typeof useSettingsGuard>;
  reloadConfig: () => void;
  needsRestart: () => void;
  addFolder: () => Promise<void>;
  onServer: boolean;
  installedRuntimes: Installed;
  /** Shows another section, as a link from one section to another does. */
  openSection: (section: string) => void;
};

export const SettingsPageContext = createContext<SettingsPageContextValue | null>(null);

export function useSettingsPage(): SettingsPageContextValue {
  const value = useContext(SettingsPageContext);
  if (!value) throw new Error("A settings section needs the Settings window around it.");
  return value;
}

/** What a section of daemon settings shows before it has them; null once it does. */
export function configGate({ client, config }: Pick<SettingsPageContextValue, "client" | "config">): ReactElement | null {
  if (!client) return createElement(EmptyState, { title: "Connect to imperium-core to change these settings." });
  if (!config) return createElement(LoadingState);
  return null;
}
