// The colour table (src/settings/colours.ts) and its palettes (src/settings/palettes.ts): what a
// saved settings document yields, what is painted before the stylesheet loads, what the picker
// shows, and that the seven palettes from before the table kept their tokens. settings.ts keeps
// them through `palettesOf` on load, save and apply; it pulls in browser-only modules, so its use
// of these is checked from its source. Run with `pnpm test`.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { COLOUR_IDS, COLOURS } from "../src/settings/colours.ts";
import {
  DARK_PALETTES,
  DEFAULT_PALETTES,
  LIGHT_PALETTES,
  paletteBackground,
  paletteColour,
  paletteOptions,
  palettePreview,
  palettesOf,
} from "../src/settings/palettes.ts";
import { readTokens } from "./tokensSource.ts";

const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8").replace(/\r\n/g, "\n");
const css = readTokens().replace(/\r\n/g, "\n");

/** What a rule with exactly this selector declares. */
const block = (selector: string): string => {
  const at = css.indexOf(`\n${selector} {\n`);
  assert.ok(at >= 0, selector);
  return css.slice(css.indexOf("{", at) + 1, css.indexOf("\n}", at));
};

test("the table has the fifteen colours, each with a dark and a light palette, and blue is the default", () => {
  assert.deepEqual([...COLOUR_IDS], ["white", "silver", "cyan", "teal", "green", "lime", "amber", "orange", "rose", "magenta", "violet", "indigo", "blue", "sky", "red"]);
  assert.deepEqual(Object.keys(DARK_PALETTES), [...COLOUR_IDS]);
  assert.deepEqual(Object.keys(LIGHT_PALETTES), [...COLOUR_IDS]);
  assert.deepEqual(DEFAULT_PALETTES, { darkPalette: "blue", lightPalette: "blue" });
  // No two backgrounds look alike in either theme.
  for (const table of [DARK_PALETTES, LIGHT_PALETTES]) assert.equal(new Set(Object.values(table).map((info) => `${info.bg} ${info.glow}`)).size, COLOUR_IDS.length);
});

test("blue in light is a light blue, violet in light is lavender, and green in light is the former mint", () => {
  const channels = (hex: string) => [1, 3, 5].map((i) => Number.parseInt(hex.slice(i, i + 2), 16));
  const [r, g, b] = channels(LIGHT_PALETTES.blue.glow);
  assert.ok(b > g && g > r && g > 128, LIGHT_PALETTES.blue.glow);
  assert.equal(LIGHT_PALETTES.violet.glow, "#c4b2f6");
  assert.equal(LIGHT_PALETTES.green.glow, "#78d896");
});

test("the light accent fills of the table are the stylesheet's, and white's is the ink of each background", () => {
  for (const id of COLOUR_IDS) {
    const scope = id === "blue" ? "" : `[data-light="${id}"]`;
    const white = block(`:root[data-theme="light"]${scope}[data-accent="white"]`);
    assert.ok(white.includes(`--accent: ${COLOURS[id].ink};`), `white on ${id}`);
    if (id === "white") assert.equal(COLOURS[id].lightAccent, null);
    else assert.ok(block(`:root[data-theme="light"][data-accent="${id}"]`).includes(`--accent: ${COLOURS[id].lightAccent};`), id);
  }
});

const PINNED = {
  navy: "da6d467187d3e8a0",
  aubergine: "9a7887e004934416",
  teal: "7ed3d333a4895c7c",
  ember: "c307b22ca537d224",
  lilac: "a4881926dee91ed9",
  peach: "73658e36c6284182",
  mint: "19da86d4178652ab",
};

// The seven palettes of before, as token sets: the hash of each block's declarations, taken from
// the stylesheet before the colour table. One value changed in one of them fails here.
test("the seven palettes from before the table keep their exact token values as one side of a colour", () => {
  /** The declarations named in `names`, in that order. */
  const declarations = (text: string, names: string[]): string =>
    names.map((name) => new RegExp(`(?:^|\\n)\\s*${name}:([^;]*);`).exec(text)?.[1]?.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\s+/g, " ").trim() ?? "missing").join("\n");
  const NAMES = [
    "--bg", "--surface", "--surface-raised", "--surface-sunken", "--surface-overlay", "--code-bg", "--elev-1", "--elev-2", "--elev-3", "--scrim",
    "--backdrop-lo", "--backdrop-hi", "--backdrop", "--glass-0", "--glass-1", "--glass-2", "--glass-3", "--link", "--wordmark",
  ];
  const INKS = ["--state-hover", "--state-focus", "--state-press", "--border", "--border-strong", "--border-control", "--scrollbar", "--text", "--text-muted", "--text-subtle"];
  const digest = (selector: string, names: string[]) => createHash("sha256").update(declarations(block(selector), names)).digest("hex").slice(0, 16);
  const dark = (colour: string) => digest(colour === "blue" ? ":root" : `:root:where([data-dark="${colour}"])`, NAMES);
  const light = (colour: string) => digest(colour === "blue" ? `:root[data-theme="light"]` : `:root[data-theme="light"]:where([data-light="${colour}"])`, [...NAMES, ...INKS]);
  assert.deepEqual(
    { navy: dark("blue"), aubergine: dark("violet"), teal: dark("teal"), ember: dark("orange"), lilac: light("violet"), peach: light("orange"), mint: light("green") },
    PINNED,
  );
});

test("a saved document wears its colour in both themes; one without, or naming one unknown here, gets the default", () => {
  assert.deepEqual(palettesOf({ darkPalette: "rose", lightPalette: "rose" }), { darkPalette: "rose", lightPalette: "rose" });
  assert.deepEqual(palettesOf({ darkPalette: "red", lightPalette: "red" }), { darkPalette: "red", lightPalette: "red" });
  // The Background row writes darkPalette: it decides.
  assert.deepEqual(palettesOf({ darkPalette: "teal", lightPalette: "rose" }), { darkPalette: "teal", lightPalette: "teal" });
  assert.deepEqual(palettesOf({ lightPalette: "sky" }), { darkPalette: "sky", lightPalette: "sky" });
  assert.deepEqual(palettesOf({}), DEFAULT_PALETTES);
  // A colour a newer version saved, an old palette name, an inherited property name, or not a string.
  for (const odd of ["sunset", "peach", "navy", "toString", "__proto__", "", 3, null, undefined, { blue: true }]) {
    assert.equal(paletteColour(odd), "blue", String(odd));
  }
});

test("the background painted before the stylesheet is the palette's own, for the theme in effect", () => {
  const palettes = { darkPalette: "orange", lightPalette: "orange" } as const;
  assert.equal(paletteBackground("dark", palettes), "#0e0806");
  assert.equal(paletteBackground("light", palettes), "#f8ede4");
  assert.equal(paletteBackground("dark", DEFAULT_PALETTES), "#040813");
});

test("the picker has one option per colour, painted as its backdrop", () => {
  for (const table of [DARK_PALETTES, LIGHT_PALETTES]) {
    const options = paletteOptions(table);
    assert.deepEqual(options.map((option) => option.value), [...COLOUR_IDS]);
    for (const option of options) {
      const info = table[option.value as keyof typeof table];
      assert.deepEqual(option, { value: option.value, label: info.label, color: info.glow, fill: palettePreview(info) });
    }
  }
});

test("settings.ts defaults, loads, saves, applies and remembers the background colour", () => {
  const settings = source("../src/settings/settings.ts");
  assert.match(settings, /export const DEFAULT_SETTINGS: AppSettings = \{[^}]*\.\.\.DEFAULT_PALETTES,/);
  assert.match(settings, /return \{ \.\.\.merged, \.\.\.palettesOf\(merged\),/);
  assert.match(settings, /\.\.\.settings, \.\.\.palettesOf\(settings\), version: VERSION/);
  assert.match(settings, /const palettes = migratePalettes\(saved, resolvedTheme\(saved\.theme \?\? "system"\)\);/);
  const apply = /export function applySettings\(settings: AppSettings\): void \{([\s\S]*?)\n\}/.exec(settings)?.[1] ?? "";
  for (const line of ["const palettes = palettesOf(settings);", "root.dataset.dark = palettes.darkPalette;", "root.dataset.light = palettes.lightPalette;", "rememberPalettes(palettes);"]) {
    assert.ok(apply.includes(line), line);
  }
  // The first paint reads them too (main.tsx), before the settings document has loaded.
  const main = source("../src/main.tsx");
  assert.ok(main.includes("document.documentElement.dataset.dark = palettes.darkPalette;") && main.includes("document.documentElement.dataset.light = palettes.lightPalette;"));
});
