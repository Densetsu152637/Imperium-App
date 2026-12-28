// Settings → Appearance. Background and Accent are rows of the same colours, each shown as the
// theme in effect draws it.

import { useSyncExternalStore, type ReactNode } from "react";

import { ColourRow, type ColourOption } from "../../components/ColourRow";
import { Row } from "../../components/SettingsRow";
import { COLOUR_IDS, COLOURS, type Colour } from "../colours.ts";
import { FIELDS, type Field } from "../fields";
import { DARK_PALETTES, LIGHT_PALETTES, paletteOptions, palettesOf } from "../palettes.ts";
import { ACCENTS, DEFAULT_SETTINGS, resolvedTheme, type Accent, type AppSettings, type Theme } from "../settings";
import { useSettingsPage } from "./context";

/** Calls `changed` when the operating system turns light or dark. */
function followSystem(changed: () => void): () => void {
  const query = window.matchMedia("(prefers-color-scheme: light)");
  query.addEventListener("change", changed);
  return () => query.removeEventListener("change", changed);
}

const useThemeInEffect = (theme: Theme): "light" | "dark" => useSyncExternalStore(followSystem, () => resolvedTheme(theme));

/** The accents as the theme draws them; on light, white is the ink of the background in use. */
function accentOptions(theme: "light" | "dark", background: Colour): ColourOption[] {
  return COLOUR_IDS.map((id) => ({ value: id, label: COLOURS[id].label, color: theme === "dark" ? ACCENTS[id].base : (COLOURS[id].lightAccent ?? COLOURS[background].ink) }));
}

/** One of the two colour rows, with the reset that other rows have. */
function ColourSetting({ field, options, value, fallback, onChange }: { field: Field; options: ColourOption[]; value: Colour; fallback: Colour; onChange: (value: Colour) => void }) {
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
            <button className="ghost reset-link" onClick={() => onChange(fallback)} aria-label={`Reset ${field.label} to its default`}>
              Reset
            </button>
          </>
        ) : undefined
      }
    >
      <ColourRow label={field.label} options={options} value={value} onChange={(next) => onChange(next as Colour)} />
    </Row>
  );
}

export function AppearancePage() {
  const { fieldRows, settings, onChange } = useSettingsPage();
  const theme = useThemeInEffect(settings.theme);
  const background = palettesOf(settings).darkPalette;
  const change = (patch: Partial<AppSettings>) => onChange({ ...settings, ...patch });
  const row = (field: Field): ReactNode => {
    if (field.key === "darkPalette") {
      return (
        <ColourSetting
          key={field.key}
          field={field}
          options={paletteOptions(theme === "light" ? LIGHT_PALETTES : DARK_PALETTES)}
          value={background}
          fallback={DEFAULT_SETTINGS.darkPalette}
          onChange={(colour) => change({ darkPalette: colour, lightPalette: colour })}
        />
      );
    }
    if (field.key === "accent") {
      return (
        <ColourSetting
          key={field.key}
          field={field}
          options={accentOptions(theme, background)}
          value={settings.accent}
          fallback={DEFAULT_SETTINGS.accent}
          onChange={(accent: Accent) => change({ accent })}
        />
      );
    }
    return fieldRows([field]);
  };
  return <>{FIELDS.filter((field) => field.section === "appearance").map(row)}</>;
}
