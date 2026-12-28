// The colour rows of Appearance (components/ColourRow.tsx) and their keyboard rule
// (settings/colours.ts). The components need a browser, so their wiring is read from source;
// e2e/palettes.spec.ts drives it. Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { rowKeyTarget } from "../src/settings/colours.ts";

const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

test("the arrows step and wrap, Home and End go to the ends, and other keys are left alone", () => {
  for (const key of ["ArrowRight", "ArrowDown"]) {
    assert.equal(rowKeyTarget(key, 0, 14), 1);
    assert.equal(rowKeyTarget(key, 13, 14), 0);
  }
  for (const key of ["ArrowLeft", "ArrowUp"]) {
    assert.equal(rowKeyTarget(key, 1, 14), 0);
    assert.equal(rowKeyTarget(key, 0, 14), 13);
  }
  assert.equal(rowKeyTarget("Home", 7, 14), 0);
  assert.equal(rowKeyTarget("End", 7, 14), 13);
  for (const key of ["Tab", "Enter", " ", "Escape", "a"]) assert.equal(rowKeyTarget(key, 3, 14), null, key);
});

test("a row is a radio group with one tab stop that chooses on a key and writes the chosen name", () => {
  const row = source("../src/components/ColourRow.tsx");
  assert.match(row, /role="radiogroup" aria-label=\{label\}/);
  assert.match(row, /role="radio"/);
  assert.match(row, /tabIndex=\{index === stop \? 0 : -1\}/);
  assert.match(row, /rowKeyTarget\(event\.key, index, options\.length\)/);
  assert.match(row, /onChange\(options\[next\]\.value\);/);
  assert.match(row, /className="colour-row-name"[^>]*>\s*\{options\[chosen\]\?\.label\}/);
  assert.match(row, /import "\.\.\/styles\/settings-colours\.css";/);
});

test("Appearance has a Background and an Accent row, and nothing named dark or light palette", () => {
  const fields = source("../src/settings/fields/appearance.ts");
  assert.match(fields, /key: "darkPalette",\s*section: "appearance",\s*label: "Background",/);
  assert.match(fields, /key: "accent",\s*section: "appearance",\s*label: "Accent",/);
  assert.ok(!/dark palette|light palette|its own palette/i.test(fields));
  const page = source("../src/settings/pages/AppearancePage.tsx");
  assert.equal([...page.matchAll(/<ColourSetting\b/g)].length, 2);
  assert.match(page, /change\(\{ darkPalette: colour, lightPalette: colour \}\)/);
  assert.match(page, /useSyncExternalStore\(followSystem, \(\) => resolvedTheme\(theme\)\)/);
});
