// The environment tiles' colours (src/environments/projectIcons.tsx, the rules in
// src/settings/colours.ts). The module is a component, so what it draws is checked through the
// table it is built from and its source. Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { COLOUR_IDS, contrast, DARK_GLYPH, glyphInk, OLD_ICON_COLOURS, WHITE_GLYPH } from "../src/settings/colours.ts";

const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8").replace(/\r\n/g, "\n");

/** The dark accent fill of each colour, from settings.ts's ACCENTS table. */
const TILES = Object.fromEntries(
  [...(/export const ACCENTS[^=]*=\s*\{([\s\S]*?)\n\};/.exec(source("../src/settings/settings.ts"))?.[1] ?? "").matchAll(/^\s{2}(\w+): \{[^}]*base: "(#[0-9a-f]{6})"/gm)].map((match) => [match[1], match[2]]),
);

test("every tile has a glyph at 3:1 or more: dark where white would not read, white on the others", () => {
  assert.deepEqual(Object.keys(TILES).sort(), [...COLOUR_IDS].sort());
  const dark: string[] = [];
  for (const id of COLOUR_IDS) {
    const tile = TILES[id];
    const ink = glyphInk(tile);
    assert.ok(contrast(ink, tile) >= 3, `${id}: ${contrast(ink, tile).toFixed(2)}`);
    assert.equal(ink, contrast(WHITE_GLYPH, tile) >= 3 ? WHITE_GLYPH : DARK_GLYPH, id);
    if (ink === DARK_GLYPH) dark.push(id);
  }
  assert.deepEqual(dark, ["white", "silver", "cyan", "teal", "green", "lime", "amber", "orange", "sky"]);
});

test("each of the ten old colours has a counterpart in the table", () => {
  assert.deepEqual(OLD_ICON_COLOURS, {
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
  });
});

test("old colours show as their counterparts, defaults keep their ten slots and glyph, and an own colour is kept", () => {
  const icons = source("../src/environments/projectIcons.tsx");
  assert.match(icons, /const DEFAULT_COLORS: string\[\] = Object\.values\(OLD_ICON_COLOURS\)\.map\(\(id\) => ACCENTS\[id\]\.base\);/);
  assert.match(icons, /return \{ icon: GLYPH_NAMES\[h % GLYPH_NAMES\.length\], color: DEFAULT_COLORS\[\(h >>> 8\) % DEFAULT_COLORS\.length\] \};/);
  assert.match(icons, /\? shownColour\(env\.color\) : fallback\.color,/);
  assert.match(icons, /style=\{\{ background: color, color: glyphInk\(color\) \}\}/);
  assert.match(icons, /label: index === 0 \? "Current"/);
});

test("the environment window's Colour is the row Appearance uses", () => {
  const section = source("../src/environments/window/GeneralSection.tsx");
  assert.match(section, /<ColourRow\s+label="Colour"\s+options=\{tileOptions\(initialChoice\.color, choice\.color\)\}/);
  assert.ok(!section.includes("colour-choice"));
  assert.match(source("../src/environments/projectIcons.tsx"), /ICON_COLORS: string\[\] = COLOUR_IDS\.map\(\(id\) => ACCENTS\[id\]\.base\);/);
});
