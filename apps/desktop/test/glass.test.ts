// The two transparency sliders (src/settings/glass.ts): what a saved document yields, what is in
// effect, and the alphas they give. test/tokenContrast.test.ts proves those alphas readable and
// holds them to tokens.css. Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  DEFAULT_SLIDERS,
  FLOOR_RISE,
  GLASS_LIMITS,
  WINDOW_SAFE_LIMIT,
  fraction,
  fractionText,
  glassAlphas,
  glassFloor,
  pastSafeLimit,
  slidersInEffect,
  slidersOf,
  wantsNativeGlass,
} from "../src/settings/glass.ts";

test("a saved document keeps its sliders; one from before them, or with something that is not a fraction, gets the default", () => {
  assert.deepEqual(slidersOf({ windowTransparency: 0.25, glassTransparency: 1 }), { windowTransparency: 0.25, glassTransparency: 1 });
  assert.deepEqual(slidersOf({}), DEFAULT_SLIDERS);
  // Each is kept apart, and 0 (solid) is a choice, not a missing value.
  assert.deepEqual(slidersOf({ windowTransparency: 0 }), { windowTransparency: 0, glassTransparency: DEFAULT_SLIDERS.glassTransparency });
  for (const odd of ["0.5", null, undefined, Number.NaN, Number.POSITIVE_INFINITY, {}, true]) assert.equal(fraction(odd, 0.3), 0.3, String(odd));
  // Out of range is held to the range, never passed on.
  assert.deepEqual([fraction(7, 0), fraction(-1, 1)], [1, 0]);
  // The round trip through the settings document.
  assert.deepEqual(slidersOf(JSON.parse(JSON.stringify({ theme: "dark", ...slidersOf({ windowTransparency: 0.35, glassTransparency: 0.6 }) }))), { windowTransparency: 0.35, glassTransparency: 0.6 });
});

test("the sliders are independent, and reduced transparency makes both solid", () => {
  const sliders = { windowTransparency: 0.6, glassTransparency: 0.9 };
  assert.deepEqual(slidersInEffect(sliders, false, true), sliders);
  // No native effect (Linux, an older Windows, a browser, a detached panel): only the panes follow.
  assert.deepEqual(slidersInEffect(sliders, false, false), { windowTransparency: 0, glassTransparency: 0.9 });
  assert.deepEqual(slidersInEffect(sliders, true, true), { windowTransparency: 0, glassTransparency: 0 });
  // One moves without the other.
  assert.deepEqual(slidersInEffect({ windowTransparency: 1, glassTransparency: 0 }, false, true), { windowTransparency: 1, glassTransparency: 0 });
  assert.deepEqual(slidersInEffect({ windowTransparency: 0, glassTransparency: 1 }, false, true), { windowTransparency: 0, glassTransparency: 1 });
});

test("the window is asked to be native glass only when some desktop is to show", () => {
  assert.equal(wantsNativeGlass({ windowTransparency: 0.05, glassTransparency: 0 }, false), true);
  assert.equal(wantsNativeGlass({ windowTransparency: 0, glassTransparency: 1 }, false), false);
  assert.equal(wantsNativeGlass({ windowTransparency: 1, glassTransparency: 1 }, true), false);
});

test("at 0 everything is opaque; the glass slider stops at each theme's clamp", () => {
  for (const theme of ["dark", "light"] as const) {
    assert.deepEqual(glassAlphas(theme, { windowTransparency: 0, glassTransparency: 0 }), { backing: 1, tiers: [1, 1, 1, 1] });
    const thinnest = glassAlphas(theme, { windowTransparency: 0, glassTransparency: 1 });
    assert.deepEqual(thinnest.tiers, GLASS_LIMITS[theme].tiers.map((limit) => 1 - limit));
    // A floating surface stays near-opaque, and a raised surface is always the more opaque sheet.
    assert.ok(thinnest.tiers[3] >= 0.9, `${theme}: tier 3 stays near-opaque`);
    assert.ok(thinnest.tiers[2] > thinnest.tiers[1], theme);
  }
});

test("the window slider runs to no ground at all; the default and the safe limit are inside the readable range", () => {
  assert.equal(WINDOW_SAFE_LIMIT, 0.15);
  assert.ok(DEFAULT_SLIDERS.windowTransparency > 0 && DEFAULT_SLIDERS.windowTransparency <= WINDOW_SAFE_LIMIT);
  assert.deepEqual([0, 0.1, 0.15, 0.2, 1].map(pastSafeLimit), [false, false, false, true, true]);
  for (const theme of ["dark", "light"] as const) {
    // The ground gives up exactly what the slider says, to nothing.
    assert.deepEqual([0, 0.15, 0.5, 1].map((window) => glassAlphas(theme, { windowTransparency: window, glassTransparency: 0 }).backing), [1, 0.85, 0.5, 0]);
    // Up to the safe limit the panes have no floor: the two sliders do not touch each other.
    for (const window of [0, 0.1, WINDOW_SAFE_LIMIT]) {
      assert.equal(glassFloor(theme, window), 0);
      assert.deepEqual(glassAlphas(theme, { windowTransparency: window, glassTransparency: 1 }).tiers, glassAlphas(theme, { windowTransparency: 0, glassTransparency: 1 }).tiers);
    }
  }
});

test("past the safe limit the panes keep a floor that rises to its full value and stays, which is what keeps body text readable", () => {
  for (const theme of ["dark", "light"] as const) {
    const floor = GLASS_LIMITS[theme].floor;
    assert.equal(glassFloor(theme, WINDOW_SAFE_LIMIT + 0.1).toFixed(6), (FLOOR_RISE * 0.1).toFixed(6));
    assert.deepEqual([0.5, 0.75, 1].map((window) => glassFloor(theme, window)), [floor, floor, floor]);
    // With no ground left and the glass slider at its end, tiers 0 to 2 are the floor, not thinner; tier 3 is untouched.
    const top = glassAlphas(theme, { windowTransparency: 1, glassTransparency: 1 });
    assert.deepEqual(top.tiers.slice(0, 3), [floor, floor, floor]);
    assert.equal(top.tiers[3], 1 - GLASS_LIMITS[theme].tiers[3]);
    // A pane the glass slider already keeps more opaque than the floor is left alone.
    assert.deepEqual(glassAlphas(theme, { windowTransparency: 1, glassTransparency: 0 }).tiers, [1, 1, 1, 1]);
    // The floor never falls as the slider rises.
    const steps = Array.from({ length: 21 }, (_, index) => glassFloor(theme, index / 20));
    assert.ok(steps.every((value, index) => index === 0 || value >= steps[index - 1]));
  }
});

test("a fraction is written as boot.js reads it", () => {
  assert.deepEqual([0, 1, 0.5, 0.35, 1 / 3, 7, -1].map(fractionText), ["0", "1", "0.5", "0.35", "0.333", "1", "0"]);
  const bootScript = readFileSync(new URL("../public/boot.js", import.meta.url), "utf8");
  const pattern = new RegExp(/const fraction = \/(.*)\/;/.exec(bootScript)?.[1] ?? "$^");
  for (const value of [0, 0.05, 0.333, 0.5, 0.95, 1]) assert.ok(pattern.test(fractionText(value)), fractionText(value));
});

test("settings.ts defaults, loads and shows the sliders, and Settings has a slider for each with the preview", () => {
  const source = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
  const settings = source("../src/settings/settings.ts");
  assert.match(settings, /transparency: "system",\s*\.\.\.DEFAULT_SLIDERS,/);
  assert.ok(settings.includes("...slidersOf(merged),"));
  assert.ok(settings.includes("applyTransparency(settings.transparency, slidersOf(settings));"));
  // Reduced transparency, the app's or the system's, reaches the sliders through the one resolver.
  assert.ok(settings.includes('showGlass(sliders, mode === "reduced");'));
  const fields = source("../src/settings/fields/appearance.ts");
  for (const key of ["windowTransparency", "glassTransparency"]) {
    const entry = fields.slice(fields.indexOf(`key: "${key}",`)).split("\n  },")[0];
    assert.ok(entry.includes('section: "appearance",') && /type: "slider",\s*min: 0,\s*max: 1,/.test(entry), key);
  }
  // The window slider runs to 100 %, marks its safe limit and warns past it.
  const windowEntry = fields.slice(fields.indexOf('key: "windowTransparency",')).split("\n  },")[0];
  assert.ok(windowEntry.includes("safeMax: WINDOW_SAFE_LIMIT,") && windowEntry.includes("some text may be hard to read over bright or busy desktops."));
  assert.ok(fields.slice(fields.indexOf('key: "glassTransparency",')).split("\n  },")[0].includes("preview: true"));
});
