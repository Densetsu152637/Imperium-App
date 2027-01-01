// The one table of 15 colours a background, an accent and an environment's tile are chosen from.
// Each has a dark and a light palette (packages/ui styles/tokens, selected with `data-dark`
// and `data-light` on the root) and a dark and a light accent (`data-accent`; the dark fills are
// settings.ts's ACCENTS). Pure: no browser, so the tests and boot.ts import it freely.
// test/palettes.test.ts and test/boot.test.ts hold it to the stylesheets, boot.css, boot.js and main.rs.

/** The colours, in the order every picker shows them. */
export const COLOUR_IDS = ["white", "silver", "cyan", "teal", "green", "lime", "amber", "orange", "rose", "magenta", "violet", "indigo", "blue", "sky", "red"] as const;
export type Colour = (typeof COLOUR_IDS)[number];

/** A colour's palette in one theme, as a picker shows it: `glow` and `base` are its backdrop's light and ground; `bg` is its `--bg`. */
export type Look = { bg: string; glow: string; base: string };

/** `lightAccent` is the accent's fill on the light theme; white's is the ink of the background palette in use (`ink`). */
export type ColourInfo = { label: string; dark: Look; light: Look; ink: string; lightAccent: string | null };

export const COLOURS: Record<Colour, ColourInfo> = {
  white: {
    label: "White",
    dark: { bg: "#080808", glow: "#333333", base: "#040404" },
    light: { bg: "#efefef", glow: "#c0c0c0", base: "#fafafa" },
    ink: "#2c2c2c",
    lightAccent: null,
  },
  silver: {
    label: "Silver",
    dark: { bg: "#090806", glow: "#3a3326", base: "#040403" },
    light: { bg: "#f0efed", glow: "#c6bfb2", base: "#fafaf9" },
    ink: "#332a20",
    lightAccent: "#736c5c",
  },
  cyan: {
    label: "Cyan",
    dark: { bg: "#030c0f", glow: "#0e3743", base: "#010608" },
    light: { bg: "#e9f5f9", glow: "#74cae3", base: "#f6fbfd" },
    ink: "#003435",
    lightAccent: "#0a7186",
  },
  teal: {
    label: "Teal",
    dark: { bg: "#030c0d", glow: "#06383c", base: "#010607" },
    light: { bg: "#e7f6f7", glow: "#57d2c7", base: "#f5fcfc" },
    ink: "#00352a",
    lightAccent: "#177a69",
  },
  green: {
    label: "Green",
    dark: { bg: "#060c07", glow: "#283726", base: "#030604" },
    light: { bg: "#e9f6f0", glow: "#78d896", base: "#f6fcf9" },
    ink: "#0c3b2e",
    lightAccent: "#287a51",
  },
  lime: {
    label: "Lime",
    dark: { bg: "#080b04", glow: "#343616", base: "#040602" },
    light: { bg: "#eef5eb", glow: "#90d574", base: "#f8fcf6" },
    ink: "#2e2f00",
    lightAccent: "#5d7523",
  },
  amber: {
    label: "Amber",
    dark: { bg: "#0b0906", glow: "#492f07", base: "#060503" },
    light: { bg: "#f3efe3", glow: "#deb977", base: "#fcfbf5" },
    ink: "#3f2600",
    lightAccent: "#906317",
  },
  orange: {
    label: "Orange",
    dark: { bg: "#0e0806", glow: "#5c1e0c", base: "#080403" },
    light: { bg: "#f8ede4", glow: "#ffb282", base: "#fffaf5" },
    ink: "#4a2410",
    lightAccent: "#b15018",
  },
  rose: {
    label: "Rose",
    dark: { bg: "#0e0808", glow: "#5b1b2c", base: "#080404" },
    light: { bg: "#fbebeb", glow: "#f0b2bb", base: "#fefaf9" },
    ink: "#56002d",
    lightAccent: "#cd284f",
  },
  magenta: {
    label: "Magenta",
    dark: { bg: "#11030d", glow: "#5b0254", base: "#090006" },
    light: { bg: "#f6ecf2", glow: "#dfaeca", base: "#fdf9fb" },
    ink: "#411944",
    lightAccent: "#b337a6",
  },
  violet: {
    label: "Violet",
    dark: { bg: "#0a0514", glow: "#3a1878", base: "#05020c" },
    light: { bg: "#f1edfa", glow: "#c4b2f6", base: "#fbf9ff" },
    ink: "#2a1a66",
    lightAccent: "#764cea",
  },
  indigo: {
    label: "Indigo",
    dark: { bg: "#070616", glow: "#2b1e81", base: "#03020e" },
    light: { bg: "#edeefc", glow: "#acbbfe", base: "#f9fafe" },
    ink: "#0c2369",
    lightAccent: "#4f5de5",
  },
  blue: {
    label: "Blue",
    dark: { bg: "#040813", glow: "#132c7c", base: "#02040c" },
    light: { bg: "#e7f0fc", glow: "#8bc6fe", base: "#f7fafe" },
    ink: "#00304a",
    lightAccent: "#1e6ebe",
  },
  sky: {
    label: "Sky",
    dark: { bg: "#040b11", glow: "#15364b", base: "#00050a" },
    light: { bg: "#ebf4fb", glow: "#7dc4f5", base: "#f7fbfe" },
    ink: "#00323e",
    lightAccent: "#38bdf8",
  },
  red: {
    label: "Red",
    dark: { bg: "#100708", glow: "#68191d", base: "#080304" },
    light: { bg: "#faeded", glow: "#f2a8aa", base: "#fffafa" },
    ink: "#570d16",
    lightAccent: "#c62836",
  },
};

/** The background of someone who never chose one. */
export const DEFAULT_COLOUR: Colour = "blue";

export const isColour = (value: unknown): value is Colour => typeof value === "string" && (COLOUR_IDS as readonly string[]).includes(value);

/**
 * The ten tile colours environments were saved with before this table, each with the colour it now
 * shows as: the nearest in hue (the old ones are darker, so lightness says little).
 */
export const OLD_ICON_COLOURS: Record<string, Colour> = {
  "#2f6fdb": "blue",
  "#7b4fd6": "violet",
  "#c43f86": "rose",
  "#cf3f37": "rose",
  "#d06a1c": "orange",
  "#a67c0b": "amber",
  "#2e8b57": "green",
  "#13827f": "teal",
  "#4d6a86": "blue",
  "#6b5a45": "silver",
};

/** The dark glyph ink: the dark theme's ink on an accent fill. */
export const DARK_GLYPH = "#0a1433";
export const WHITE_GLYPH = "#ffffff";

const luminance = (hex: string): number => {
  const [r, g, b] = [1, 3, 5].map((i) => {
    const channel = Number.parseInt(hex.slice(i, i + 2), 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
};

/** WCAG's contrast ratio of two `#rrggbb` colours. */
export function contrast(a: string, b: string): number {
  const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (high + 0.05) / (low + 0.05);
}

/** The glyph on a tile: white where white reads at 3:1, else dark. */
export const glyphInk = (tile: string): string => (contrast(WHITE_GLYPH, tile) >= 3 ? WHITE_GLYPH : DARK_GLYPH);

/**
 * Where a key moves in a row of swatches: the arrows step and wrap, Home and End go to the ends;
 * null when the row leaves the key alone.
 */
export function rowKeyTarget(key: string, index: number, count: number): number | null {
  switch (key) {
    case "ArrowRight":
    case "ArrowDown":
      return (index + 1) % count;
    case "ArrowLeft":
    case "ArrowUp":
      return (index - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}
