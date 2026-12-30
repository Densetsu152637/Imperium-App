// The Background and Accent rows: the same colours, each shown as the theme in effect draws it.

import { useSyncExternalStore } from "react";

import { ColourRow, type ColourOption } from "../components/ColourRow";
import { Row } from "../components/SettingsRow";
import { COLOUR_IDS, COLOURS, type Colour } from "./colours.ts";
import type { Field } from "./fields";
import { DARK_PALETTES, LIGHT_PALETTES, paletteOptions, palettesOf } from "./palettes.ts";
import { ACCENTS, DEFAULT_SETTINGS, resolvedTheme, type AppSettings, type Theme } from "./settings";

/** Calls `changed` when the operating system turns light or dark. */
function followSystem(changed: () => void): () => void {
  const query = window.matchMedia("(prefers-color-scheme: light)");
  query.addEventListener("change", changed);
  return () => query.removeEventListener("change", changed);
}

const useThemeInEffect = (theme: Theme): "light" | "dark" => useSyncExternalStore(followSystem, () => resolvedTheme(theme), () => resolvedTheme(theme));

/** The accents as the theme draws them; on light, white is the ink of the background in use. */
function accentOptions(theme: "light" | "dark", background: Colour): ColourOption[] {
  return COLOUR_IDS.map((id) => ({ value: id, label: COLOURS[id].label, color: theme === "dark" ? ACCENTS[id].base : (COLOURS[id].lightAccent ?? COLOURS[background].ink) }));
}

/** One of the two colour rows, with the reset that other rows have. */
export function ColourSettingRow({ field, settings, onChange }: { field: Field; settings: AppSettings; onChange: (settings: AppSettings) => void }) {
  const theme = useThemeInEffect(settings.theme);
  const background = palettesOf(settings).darkPalette;
  const isAccent = field.key === "accent";
  const value: Colour = isAccent ? settings.accent : background;
  const fallback: Colour = isAccent ? DEFAULT_SETTINGS.accent : DEFAULT_SETTINGS.darkPalette;
  const options = isAccent ? accentOptions(theme, background) : paletteOptions(theme === "light" ? LIGHT_PALETTES : DARK_PALETTES);
  const change = (colour: Colour) => onChange(isAccent ? { ...settings, accent: colour } : { ...settings, darkPalette: colour, lightPalette: colour });
  const changed = value !== fallback;
  const text = `Default: ${COLOURS[fallback].label}`;
  return (
    <Row
      label={field.label}
      description={field.description}
      controlPlacement="below"
      tooltip={changed ? undefined : text}
      badge={
        changed ? (
          <>
            <span className="settings-default">{text}</span>
            <button className="ghost reset-link" onClick={() => change(fallback)} aria-label={`Reset ${field.label} to its default`}>
              Reset
            </button>
          </>
        ) : undefined
      }
    >
      <ColourRow label={field.label} options={options} value={value} onChange={(next) => change(next as Colour)} />
    </Row>
  );
}
