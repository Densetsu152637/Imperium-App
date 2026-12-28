// The palettes of each theme, out of the colour table (colours.ts): what a saved settings document
// yields, what the picker shows, and the `--bg` the loading screen and the native window paint
// before the stylesheet arrives. The token sets are in packages/ui styles/tokens. Pure: no browser,
// so the tests and boot.ts import it freely.
// test/palettes.test.ts and test/boot.test.ts hold it to tokens.css, boot.css, boot.js and main.rs.

import { COLOUR_IDS, COLOURS, DEFAULT_COLOUR, isColour, type Colour, type Look } from "./colours.ts";

/** One palette, as the picker shows it. */
export type PaletteInfo = { label: string } & Look;

const table = (theme: "dark" | "light"): Record<Colour, PaletteInfo> =>
  Object.fromEntries(COLOUR_IDS.map((id) => [id, { label: COLOURS[id].label, ...COLOURS[id][theme] }])) as Record<Colour, PaletteInfo>;

export const DARK_PALETTES = table("dark");
export const LIGHT_PALETTES = table("light");

export type DarkPalette = Colour;
export type LightPalette = Colour;
/** One background colour, saved under both names: each theme paints its own palette of it. */
export type Palettes = { darkPalette: DarkPalette; lightPalette: LightPalette };

export const DEFAULT_PALETTES: Palettes = { darkPalette: DEFAULT_COLOUR, lightPalette: DEFAULT_COLOUR };

/** A saved or remembered value as a colour: itself when known, else the default. */
export const paletteColour = (value: unknown): Colour => (isColour(value) ? value : DEFAULT_COLOUR);

/**
 * The palettes of a settings document. They are one colour: `darkPalette` is the one the
 * Background row writes, so it decides, and `lightPalette` stands in only when it is unknown.
 */
export const palettesOf = (saved: { darkPalette?: unknown; lightPalette?: unknown }): Palettes => {
  const colour = isColour(saved.darkPalette) ? saved.darkPalette : paletteColour(saved.lightPalette);
  return { darkPalette: colour, lightPalette: colour };
};

/** `--bg` for a theme and its palette: what is painted before the stylesheet loads. */
export const paletteBackground = (theme: "light" | "dark", palettes: Palettes): string =>
  theme === "light" ? LIGHT_PALETTES[palettes.lightPalette].bg : DARK_PALETTES[palettes.darkPalette].bg;

/** The picture of a palette in the picker: its glow over its ground, as the backdrop paints them. */
export const palettePreview = ({ glow, base }: Look): string => `radial-gradient(circle at 30% 25%, ${glow} 0%, ${base} 75%)`;

/** A picker's options, in the colours' order. */
export const paletteOptions = (palettes: Record<string, PaletteInfo>): { value: string; label: string; color: string; fill: string }[] =>
  Object.entries(palettes).map(([value, info]) => ({ value, label: info.label, color: info.glow, fill: palettePreview(info) }));
