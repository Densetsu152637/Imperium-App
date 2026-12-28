// The title bar's Help menu: the tour, the keyboard settings and About (entries in helpMenuItems.ts).

import { Info, Keyboard, Route, Settings, type LucideIcon } from "lucide-react";

import { Menu, type MenuItem } from "../components/Menu";
import { helpEntries, type HelpAction } from "./helpMenuItems";

const HELP_ICONS: Record<HelpAction, LucideIcon> = { tour: Route, shortcuts: Keyboard, about: Settings };

export function HelpMenu({ onTour, onSettings, extra = [] }: { onTour: () => void; onSettings: (section: string) => void; /** The account's entries in a narrow window. */ extra?: MenuItem[] }) {
  return (
    <Menu
      label="Help"
      icon={Info}
      items={[...helpEntries().map((entry) => ({
        label: entry.label,
        title: entry.title,
        icon: HELP_ICONS[entry.action],
        separatorBefore: entry.separatorBefore,
        onSelect: () => (entry.action === "tour" ? onTour() : onSettings(entry.action === "shortcuts" ? "shortcuts" : "about")),
      })), ...extra]}
    />
  );
}
