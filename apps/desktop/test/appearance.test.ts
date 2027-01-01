// The appearance rules of src/settings/appearance.ts: the transparency in effect and the one-time
// moves of the old default accent and the old palette pair. Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { register } from "node:module";
import { test } from "node:test";

register(
  `data:text/javascript,${encodeURIComponent(`export async function resolve(specifier, context, next) {
    try { return await next(specifier, context); } catch (error) {
      if (!specifier.startsWith(".")) throw error;
      for (const end of [".ts", ".tsx", "/index.ts"]) { try { return await next(specifier + end, context); } catch {} }
      throw error;
    }
  }`)}`,
);
import { migrateAccent, migratePalettes, resolvedTransparency, SETTINGS_VERSION } from "../src/settings/appearance.ts";
const { DEFAULT_SETTINGS } = await import("../src/settings/settings.ts");

const system = (...on: string[]) => (query: string) => on.includes(query);

test("fresh reading defaults use 95 percent without changing the application-wide scale", () => {
  assert.equal(DEFAULT_SETTINGS.uiScale, 1);
  assert.equal(DEFAULT_SETTINGS.proseScale, 0.95);
  assert.equal(DEFAULT_SETTINGS.codeScale, 0.95);
});

test("glass and reduced are what was chosen; system follows the operating system", () => {
  assert.equal(resolvedTransparency("glass", system()), "glass");
  assert.equal(resolvedTransparency("reduced", system()), "reduced");
  assert.equal(resolvedTransparency("system", system()), "glass");
  assert.equal(resolvedTransparency("system", system("(prefers-reduced-transparency: reduce)")), "reduced");
  assert.equal(resolvedTransparency("system", system("(prefers-contrast: more)")), "reduced");
  // A chosen glass is kept when the system only prefers less transparency or more contrast.
  assert.equal(resolvedTransparency("glass", system("(prefers-reduced-transparency: reduce)", "(prefers-contrast: more)")), "glass");
});

test("forced colours are always reduced, whatever was chosen", () => {
  for (const chosen of ["system", "glass", "reduced"] as const) {
    assert.equal(resolvedTransparency(chosen, system("(forced-colors: active)")), "reduced");
  }
});

test("a saved cyan from before white was the default moves to white once; a chosen accent is kept", () => {
  assert.equal(migrateAccent({ accent: "cyan", version: 1 }), "white");
  assert.equal(migrateAccent({ accent: "cyan" }), "white");
  assert.equal(migrateAccent({ version: 1 }), "white");
  assert.equal(migrateAccent({ accent: "violet", version: 1 }), null);
  // After the move the document is at this version, so cyan chosen again stays.
  assert.equal(migrateAccent({ accent: "cyan", version: SETTINGS_VERSION }), null);
});

test("a document that has moved its accent once does not move it again", () => {
  // Version 2 moved the accent; version 3 is about the palettes only.
  assert.equal(migrateAccent({ accent: "cyan", version: 2 }), null);
});

const moved = (darkPalette: unknown, lightPalette: unknown, theme: "light" | "dark" = "dark") => migratePalettes({ darkPalette, lightPalette, version: 2 }, theme);
const both = (colour: string) => ({ darkPalette: colour, lightPalette: colour });

test("a saved pair of one colour moves to that colour, whatever the theme", () => {
  for (const theme of ["light", "dark"] as const) {
    assert.deepEqual(moved("aubergine", "lilac", theme), both("violet"));
    assert.deepEqual(moved("ember", "peach", theme), both("orange"));
    // Saved by this version, then by an older one that kept the names.
    assert.deepEqual(moved("sky", "sky", theme), both("sky"));
  }
});

test("the untouched default pair moves to blue, saved or never written", () => {
  for (const theme of ["light", "dark"] as const) {
    assert.deepEqual(moved("navy", "lilac", theme), both("blue"));
    assert.deepEqual(moved(undefined, undefined, theme), both("blue"));
    assert.deepEqual(migratePalettes({}, theme), both("blue"));
  }
});

test("any other pair moves to the colour of the theme in effect", () => {
  assert.deepEqual(moved("teal", "mint", "dark"), both("teal"));
  assert.deepEqual(moved("teal", "mint", "light"), both("green"));
  assert.deepEqual(moved("navy", "peach", "dark"), both("blue"));
  assert.deepEqual(moved("navy", "peach", "light"), both("orange"));
  assert.deepEqual(moved("ember", "lilac", "light"), both("violet"));
  // A value this version does not know stands for that theme's old default.
  assert.deepEqual(moved("sunset", "peach", "light"), both("orange"));
  assert.deepEqual(moved("toString", "peach", "dark"), both("blue"));
});

test("a pair moves once", () => {
  assert.equal(SETTINGS_VERSION, 3);
  assert.equal(migratePalettes({ darkPalette: "ember", lightPalette: "mint", version: SETTINGS_VERSION }, "light"), null);
});
