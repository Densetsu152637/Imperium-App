// The appearance rules that need no browser: which transparency is in effect, and the one-time
// moves of the old default accent and the old palette pair. settings.ts applies them;
// test/appearance.test.ts checks them.

import { DEFAULT_COLOUR, isColour, type Colour } from "./colours.ts";

/** Glass panes or opaque ones; "system" is reduced when the operating system asks for less transparency or more contrast. */
export type Transparency = "system" | "glass" | "reduced";

/**
 * The settings document's version. 2: white became the default accent, and a saved cyan moved to
 * it once. 3: the dark and light palettes became one background colour.
 */
export const SETTINGS_VERSION = 3;
const ACCENT_VERSION = 2;

/** What the operating system can ask for that makes "system" resolve to reduced. */
export const REDUCED_QUERIES = ["(prefers-reduced-transparency: reduce)", "(prefers-contrast: more)", "(forced-colors: active)"];

/**
 * The transparency in effect, given what the operating system asks for (`matches` answers a media
 * query). "system" is reduced when it asks for less transparency or more contrast; forced colours
 * are always reduced, whatever was chosen. A web view that does not know a query answers false,
 * and the setting still works.
 */
export function resolvedTransparency(transparency: Transparency, matches: (query: string) => boolean): "glass" | "reduced" {
  if (matches("(forced-colors: active)")) return "reduced";
  if (transparency === "glass" || transparency === "reduced") return transparency;
  return REDUCED_QUERIES.some(matches) ? "reduced" : "glass";
}

/**
 * The accent a document from before version 2 moves to, or null to keep what it has. Settings are
 * saved whole, so a saved cyan cannot be told from the old default: it moves to white once, and
 * cyan stays a choice in Settings → Appearance. Any other accent was chosen, and is kept.
 */
export function migrateAccent(saved: { accent?: unknown; version?: number }): "white" | null {
  if ((saved.version ?? 1) >= ACCENT_VERSION) return null;
  return saved.accent === undefined || saved.accent === "cyan" ? "white" : null;
}

/** The seven palettes from before the colour table, each with the colour it is now a side of. */
const OLD_PALETTES: Record<string, Colour> = {
  navy: "blue",
  aubergine: "violet",
  teal: "teal",
  ember: "orange",
  lilac: "violet",
  peach: "orange",
  mint: "green",
};

const colourOf = (saved: unknown, fallback: string): Colour => {
  const name = typeof saved === "string" && (Object.hasOwn(OLD_PALETTES, saved) || isColour(saved)) ? saved : fallback;
  return isColour(name) ? name : (OLD_PALETTES[name] ?? DEFAULT_COLOUR);
};

/**
 * The one background colour a document from before version 3 moves to, under both names, or null
 * to keep what it has. A pair of one colour is that colour; the untouched default (navy with
 * lilac) is blue; any other pair is the colour of the theme in effect.
 */
export function migratePalettes(saved: { darkPalette?: unknown; lightPalette?: unknown; version?: number }, theme: "light" | "dark"): { darkPalette: Colour; lightPalette: Colour } | null {
  if ((saved.version ?? 1) >= SETTINGS_VERSION) return null;
  const dark = colourOf(saved.darkPalette, "navy");
  const light = colourOf(saved.lightPalette, "lilac");
  const untouched = (saved.darkPalette ?? "navy") === "navy" && (saved.lightPalette ?? "lilac") === "lilac";
  const colour = dark === light ? dark : untouched ? DEFAULT_COLOUR : theme === "light" ? light : dark;
  return { darkPalette: colour, lightPalette: colour };
}

/** The window frame: the system's title bar (the default), or Imperium's own (src-tauri/src/window_frame.rs). */
export type WindowFrame = "system" | "imperium";

/** A saved frame as a choice this version knows; anything else is the system frame. */
export const windowFrameOf = (saved: unknown): WindowFrame => (saved === "imperium" ? "imperium" : "system");

/** What the `Window frame` row offers on this system. Only Windows and macOS have Imperium's frame. */
export function windowFrameChoices(userAgent: string): { description: string; options: { value: WindowFrame; label: string }[] } {
  const system = { value: "system" as const, label: "System" };
  if (/Windows|Macintosh|Mac OS/.test(userAgent)) {
    return {
      description: "System keeps the operating system's title bar; Imperium draws its own in its place (on macOS the traffic lights stay). Applies at the next start.",
      options: [system, { value: "imperium", label: "Imperium" }],
    };
  }
  return {
    description: "Only the system frame is offered here: on Linux the window borders and buttons belong to the desktop, and Imperium's own would not behave like them.",
    options: [system],
  };
}
