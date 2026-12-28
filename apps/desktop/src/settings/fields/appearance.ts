// Settings → Appearance.

import { windowFrameChoices } from "../appearance.ts";
import { WINDOW_SAFE_LIMIT } from "../glass";
import { DARK_PALETTES, LIGHT_PALETTES, paletteOptions } from "../palettes";
import { ACCENTS } from "../settings";
import { choices, percent, type Field } from "./types.ts";

/** The `Window frame` row for a system, named by its user agent. */
export function windowFrameField(userAgent: string): Field {
  const { description, options } = windowFrameChoices(userAgent);
  return { key: "windowFrame", section: "appearance", label: "Window frame", description, control: { type: "select", options } };
}

export const APPEARANCE_FIELDS: Field[] = [
  // Appearance
  {
    key: "theme",
    section: "appearance",
    label: "Theme",
    description: "System follows the operating system. Each theme has its own palette, chosen below.",
    control: { type: "select", options: choices([["system", "System"], ["light", "Light"], ["dark", "Dark"]]) },
  },
  {
    key: "darkPalette",
    section: "appearance",
    label: "Dark palette",
    description: "The backdrop's glow and the surfaces of the dark theme. Navy is the default.",
    control: { type: "swatches", options: paletteOptions(DARK_PALETTES) },
  },
  {
    key: "lightPalette",
    section: "appearance",
    label: "Light palette",
    description: "The backdrop's glow and the surfaces of the light theme. Lilac is the default.",
    control: { type: "swatches", options: paletteOptions(LIGHT_PALETTES) },
  },
  {
    key: "accent",
    section: "appearance",
    label: "Accent colour",
    description: "Buttons, highlights, and the connection light. White is the default; on the light themes it draws as dark ink.",
    control: { type: "swatches", options: Object.entries(ACCENTS).map(([value, { label, base }]) => ({ value, label, color: base })) },
  },
  {
    key: "transparency",
    section: "appearance",
    label: "Transparency",
    description:
      "Glass draws panes as translucent sheets over the backdrop; Reduced makes every surface opaque, the window solid and turns blur off, whatever the two sliders below say. System follows the operating system's reduced-transparency and contrast settings. High-contrast (forced) colours are always reduced.",
    control: { type: "select", options: choices([["system", "System"], ["glass", "Glass"], ["reduced", "Reduced"]]) },
  },
  {
    key: "windowTransparency",
    section: "appearance",
    label: "Window transparency",
    description: `How much of the desktop shows, blurred, through the window. At 0% the window is solid. Up to the mark at ${percent(WINDOW_SAFE_LIMIT)} every text keeps its contrast over any desktop; past it that is your choice. Needs Windows 11 or macOS; elsewhere the window stays solid.`,
    control: {
      type: "slider",
      min: 0,
      max: 1,
      step: 0.05,
      format: percent,
      safeMax: WINDOW_SAFE_LIMIT,
      warning: `Above ${percent(WINDOW_SAFE_LIMIT)}, some text may be hard to read over bright or busy desktops.`,
    },
  },
  {
    key: "glassTransparency",
    section: "appearance",
    label: "Glass transparency",
    description: "How see-through the panes are over the backdrop. At 0% they are solid; 100% is the most that keeps text readable.",
    control: { type: "slider", min: 0, max: 1, step: 0.05, format: percent, preview: true },
  },
  windowFrameField(typeof navigator === "undefined" ? "" : navigator.userAgent),
  {
    key: "uiScale",
    section: "appearance",
    label: "Interface scale",
    description: "The size of everything outside messages and code.",
    control: { type: "slider", min: 0.5, max: 3, step: 0.05, format: percent },
  },
  {
    key: "proseScale",
    section: "appearance",
    label: "Message text",
    description: "The size of conversation text.",
    control: { type: "slider", min: 0.5, max: 3, step: 0.05, format: percent },
  },
  {
    key: "codeScale",
    section: "appearance",
    label: "Code text",
    description: "The size of code blocks and tool output.",
    control: { type: "slider", min: 0.5, max: 3, step: 0.05, format: percent },
  },
  {
    key: "maxProseCh",
    section: "appearance",
    label: "Line length",
    description: "The widest a line of message text gets, in characters.",
    control: { type: "slider", min: 50, max: 200, step: 5, format: (value) => `${value} ch` },
  },
  {
    key: "density",
    section: "appearance",
    label: "Density",
    description: "Spacing between and inside panels.",
    control: { type: "select", options: choices([["compact", "Compact"], ["comfortable", "Comfortable"], ["spacious", "Spacious"]]) },
  },
  {
    key: "proseFont",
    section: "appearance",
    label: "Message font",
    description: "The typeface for conversation text.",
    control: { type: "select", options: choices([["sans", "Sans-serif"], ["serif", "Serif"], ["mono", "Monospace"]]) },
  },
  {
    key: "reduceMotion",
    section: "appearance",
    label: "Reduce motion",
    description: "Turn off animations and transitions.",
    control: { type: "toggle" },
  },
];
