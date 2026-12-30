// Project icons: a small glyph on a coloured tile. Each project gets a default derived from its
// path, and the user's own choices are remembered per viewer in local storage.

import { Folder } from "lucide-react";
import { useCallback, useState } from "react";

import { COLOUR_IDS, COLOURS, glyphInk, OLD_ICON_COLOURS } from "../settings/colours.ts";
import { ACCENTS } from "../settings/settings.ts";
import { iconFor, iconName } from "../shared/icons.ts";

/** A saved icon name from the app's icon registry (icons.ts). */
export type Glyph = string;
/** The glyphs defaults are drawn from: the original project set, so defaults never change. */
export const GLYPH_NAMES: Glyph[] = [
  "folder",
  "code",
  "book",
  "flask",
  "rocket",
  "star",
  "briefcase",
  "chart",
  "music",
  "camera",
  "globe",
  "bolt",
];

/** Tile colours: the fourteen of the colour table, as the dark theme's accent fills, the same in both themes. */
export const ICON_COLORS: string[] = COLOUR_IDS.map((id) => ACCENTS[id].base);

/** The ten slots a default colour is drawn from, one for each old tile colour, so defaults do not jump around. */
const DEFAULT_COLORS: string[] = Object.values(OLD_ICON_COLOURS).map((id) => ACCENTS[id].base);

/** A tile colour as it shows: one of the ten old ones is its counterpart in the table, any other is itself. */
export function shownColour(color: string): string {
  const old = OLD_ICON_COLOURS[color.toLowerCase()];
  return old ? ACCENTS[old].base : color;
}

/** A swatch for each of the fourteen colours, and a `Current` one for each of `kept` that is none of them. */
export function tileOptions(...kept: string[]): { value: string; label: string; color: string }[] {
  const table = COLOUR_IDS.map((id) => ({ value: ACCENTS[id].base, label: COLOURS[id].label, color: ACCENTS[id].base }));
  const own = [...new Set(kept.map((color) => color.toLowerCase()))].filter((color) => !table.some((option) => option.value === color));
  return [...table, ...own.map((color, index) => ({ value: color, label: index === 0 ? "Current" : `Current ${index + 1}`, color }))];
}

export type ProjectIconChoice = { icon: Glyph; color: string };

const KEY = "imperium.projectIcons";

/** FNV-1a, so a project keeps the same default icon on every machine. */
function hash(text: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return h >>> 0;
}

export function defaultIcon(path: string): ProjectIconChoice {
  const h = hash(path);
  return { icon: GLYPH_NAMES[h % GLYPH_NAMES.length], color: DEFAULT_COLORS[(h >>> 8) % DEFAULT_COLORS.length] };
}

function loadChoices(): Record<string, ProjectIconChoice> {
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "null") as Record<string, ProjectIconChoice> | null;
    if (!saved || typeof saved !== "object") return {};
    // Drop entries naming a glyph this version does not draw.
    return Object.fromEntries(Object.entries(saved).filter(([, choice]) => choice && isGlyph(choice.icon)));
  } catch {
    return {};
  }
}

function saveChoices(choices: Record<string, ProjectIconChoice>): void {
  try {
    localStorage.setItem(KEY, JSON.stringify(choices));
  } catch {
    // Unavailable storage only means the icons are not remembered.
  }
}

export type ProjectIcons = {
  iconFor: (path: string) => ProjectIconChoice;
  /** Sets a project's icon; `null` returns it to the default. */
  setIcon: (path: string, choice: ProjectIconChoice | null) => void;
};

export function useProjectIcons(): ProjectIcons {
  const [choices, setChoices] = useState(loadChoices);
  const iconFor = useCallback(
    (path: string) => choices[normalizeProject(path)] ?? defaultIcon(normalizeProject(path)),
    [choices],
  );
  const setIcon = useCallback((path: string, choice: ProjectIconChoice | null) => {
    setChoices((all) => {
      const next = { ...all };
      if (choice) next[normalizeProject(path)] = choice;
      else delete next[normalizeProject(path)];
      saveChoices(next);
      return next;
    });
  }, []);
  return { iconFor, setIcon };
}

/** One spelling per folder: Windows paths arrive with either slash, so compare them with forward
 * slashes and no trailing separator. */
export const normalizeProject = (path: string): string => path.replaceAll("\\", "/").replace(/\/+$/, "");

/** Whether two folder paths name the same folder (drive letters and Windows paths ignore case). */
export function sameFolder(a: string, b: string): boolean {
  const left = normalizeProject(a);
  const right = normalizeProject(b);
  if (left === right) return true;
  const windows = /^[a-z]:\//i.test(left) || left.startsWith("//");
  return windows && left.toLowerCase() === right.toLowerCase();
}

export const isGlyph = (name: string | null | undefined): name is Glyph => iconName(name) !== null;

/** An environment's icon: its own choice when set, else a default derived from its id. */
export function environmentIcon(env: { id: string; icon: string | null; color: string | null }): ProjectIconChoice {
  const fallback = defaultIcon(env.id);
  return {
    icon: iconName(env.icon) ?? fallback.icon,
    color: env.color && /^#[0-9a-f]{6}$/i.test(env.color) ? shownColour(env.color) : fallback.color,
  };
}

export const projectName = (path: string): string => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

export function GlyphSvg({ glyph }: { glyph: Glyph }) {
  const Icon = iconFor(glyph) ?? Folder;
  return <Icon aria-hidden="true" focusable="false" />;
}

/** The coloured tile. Decorative; whatever wraps it supplies the accessible name. */
export function ProjectIcon({ choice, size = "normal" }: { choice: ProjectIconChoice; size?: "normal" | "small" }) {
  const color = shownColour(choice.color);
  return (
    // The glyph's ink depends on the tile colour: the pair is data, so both come from here, not the stylesheet.
    <span className={`project-icon ${size}`} style={{ background: color, color: glyphInk(color) }}>
      <GlyphSvg glyph={choice.icon} />
    </span>
  );
}
