// The loading screen's removal logic and fallback (src/shared/boot.ts). Run with `pnpm test`.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { runInNewContext } from "node:vm";

import {
  afterPaint,
  BOOT_BACKGROUND,
  bootPalettes,
  bootTheme,
  FADE_MS,
  FALLBACK_MS,
  GLASS_KEYS,
  PALETTE_KEYS,
  rememberGlass,
  rememberPalettes,
  rememberTheme,
  startSplash,
  THEME_KEY,
  type SplashParts,
  type SplashTimers,
} from "../src/shared/boot.ts";
import { DARK_PALETTES, DEFAULT_PALETTES, LIGHT_PALETTES } from "../src/settings/palettes.ts";
import { readTokens } from "./tokensSource.ts";

function fixture() {
  const timers: { id: number; ms: number; run: () => void; live: boolean }[] = [];
  const clock: SplashTimers = {
    after(ms, run) {
      const timer = { id: timers.length, ms, run, live: true };
      timers.push(timer);
      return timer.id;
    },
    cancel(handle) {
      const timer = timers[handle as number];
      if (timer) timer.live = false;
    },
  };
  const state = { removed: 0, busy: true };
  const parts: SplashParts = {
    splash: { dataset: {}, remove: () => void state.removed++ },
    busy: { removeAttribute: () => void (state.busy = false) },
  };
  const fire = (ms: number) => {
    for (const timer of timers.filter((t) => t.live && t.ms === ms)) {
      timer.live = false;
      timer.run();
    }
  };
  return { clock, parts, state, fire, timers };
}

test("dismissing fades out, clears aria-busy, then removes the screen", () => {
  const { clock, parts, state, fire } = fixture();
  const dismiss = startSplash(parts, clock);
  dismiss();
  assert.equal(parts.splash?.dataset.state, "leaving");
  assert.equal(state.busy, false);
  assert.equal(state.removed, 0);
  fire(FADE_MS);
  assert.equal(state.removed, 1);
});

test("dismissing cancels the fallback and is idempotent", () => {
  const { clock, parts, state, fire, timers } = fixture();
  const dismiss = startSplash(parts, clock);
  dismiss();
  dismiss();
  fire(FALLBACK_MS);
  fire(FADE_MS);
  assert.equal(state.removed, 1);
  assert.equal(timers.filter((t) => t.ms === FADE_MS).length, 1);
});

test("the fallback removes the screen when the panels never report in", () => {
  const { clock, parts, state, fire } = fixture();
  startSplash(parts, clock);
  fire(FALLBACK_MS);
  assert.equal(parts.splash?.dataset.state, "leaving");
  assert.equal(state.busy, false);
  fire(FADE_MS);
  assert.equal(state.removed, 1);
});

test("a page without the loading screen still clears aria-busy", () => {
  const { clock, state } = fixture();
  startSplash({ splash: null, busy: { removeAttribute: () => void (state.busy = false) } }, clock)();
  assert.equal(state.busy, false);
});

test("afterPaint dismisses only on the second frame", () => {
  const frames: (() => void)[] = [];
  let dismissed = 0;
  afterPaint(
    () => void dismissed++,
    (run) => void frames.push(run),
  );
  assert.equal(frames.length, 1);
  frames.shift()?.();
  assert.equal(dismissed, 0);
  assert.equal(frames.length, 1);
  frames.shift()?.();
  assert.equal(dismissed, 1);
});

test("dismissing after the fallback has already fired is a no-op", () => {
  const { clock, parts, state, fire, timers } = fixture();
  const dismiss = startSplash(parts, clock);
  fire(FALLBACK_MS);
  dismiss();
  fire(FADE_MS);
  assert.equal(state.removed, 1);
  assert.equal(timers.filter((t) => t.ms === FADE_MS).length, 1);
});

test("every palette's background agrees across the CSS, TypeScript, and Rust copies, and the loading screen's accent is the palette's", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8").toLowerCase();
  const styles = readTokens().toLowerCase();
  const bootCss = read("../public/boot.css");
  const mainRs = read("../src-tauri/src/main.rs");
  const config = read("../src-tauri/tauri.conf.json");
  const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  /** A token's value in the first rule whose selector list ends with `selector`. */
  const token = (selector: string, name: string): string | undefined => new RegExp(`${escaped(selector)} \\{[^}]*${name}: (#[0-9a-f]{6})`).exec(styles)?.[1];
  /** The declarations of the boot.css rule with exactly this selector. */
  const bootRule = (selector: string): string => new RegExp(`(?:^|\\n)\\s*${escaped(selector)} \\{([^}]*)\\}`).exec(bootCss)?.[1] ?? "";
  const bytes = (hex: string) => [1, 3, 5].map((i) => `0x${hex.slice(i, i + 2)}`).join(", ");

  // The defaults: the theme's own block in tokens.css, and what boot.ts exports.
  assert.deepEqual(BOOT_BACKGROUND, { dark: DARK_PALETTES[DEFAULT_PALETTES.darkPalette].bg, light: LIGHT_PALETTES[DEFAULT_PALETTES.lightPalette].bg });
  assert.equal(token(":root", "--bg"), BOOT_BACKGROUND.dark);
  assert.equal(token(`:root[data-theme="light"]`, "--bg"), BOOT_BACKGROUND.light);
  // The window is built with no colour of its own. The shell repaints a transparent window's
  // surface with its build-time colour on every redraw, under the page, and a run-time change
  // never reaches that; a colour here would tint the native glass of every palette. Solid is
  // main.rs's doing (paint_background), before the hidden window is shown.
  assert.ok(!config.includes('"backgroundcolor"'));

  for (const [name, { bg }] of Object.entries(DARK_PALETTES)) {
    const fallback = name === DEFAULT_PALETTES.darkPalette;
    assert.equal(token(fallback ? ":root" : `:root:where([data-dark="${name}"])`, "--bg"), bg, `tokens.css, dark ${name}`);
    assert.ok(bootRule(fallback ? ":root" : `:root[data-dark="${name}"]`).includes(`--boot-bg: ${bg}`), `boot.css, dark ${name}`);
    assert.ok(mainRs.includes(fallback ? `(false, _) => color(${bytes(bg)}, 0xff)` : `(false, some("${name}")) => color(${bytes(bg)}, 0xff)`), `main.rs, dark ${name}`);
  }
  for (const [name, { bg }] of Object.entries(LIGHT_PALETTES)) {
    const fallback = name === DEFAULT_PALETTES.lightPalette;
    const scope = fallback ? "" : `[data-light="${name}"]`;
    assert.equal(token(fallback ? `:root[data-theme="light"]` : `:root[data-theme="light"]:where([data-light="${name}"])`, "--bg"), bg, `tokens.css, light ${name}`);
    // The white accent inverts to the palette's ink; the loading screen's mark is drawn in it.
    const accent = token(fallback ? `:root[data-theme="light"][data-accent="white"]` : `:root[data-theme="light"][data-light="${name}"][data-accent="white"]`, "--accent");
    assert.ok(accent, `tokens.css, light ${name} accent`);
    // Both ways the page can be light: the remembered theme, and the system's before any is remembered.
    for (const selector of [`:root[data-theme="light"]${scope}`, `:root:not([data-theme])${scope}`]) {
      const rule = bootRule(selector);
      assert.ok(rule.includes(`--boot-bg: ${bg}`) && rule.includes(`--boot-accent: ${accent}`), `boot.css, ${selector}`);
    }
    assert.ok(mainRs.includes(fallback ? `(true, _) => color(${bytes(bg)}, 0xff)` : `(true, some("${name}")) => color(${bytes(bg)}, 0xff)`), `main.rs, light ${name}`);
  }
  assert.equal(token(":root[data-accent=\"white\"]", "--accent"), /:root \{ --boot-bg: #[0-9a-f]{6}; --boot-accent: (#[0-9a-f]{6})/.exec(bootCss)?.[1]);
});

test("the boot theme is the remembered one, else the system's", () => {
  assert.equal(bootTheme("light", false), "light");
  assert.equal(bootTheme("dark", true), "dark");
  assert.equal(bootTheme("system", true), "light");
  assert.equal(bootTheme(null, false), "dark");
});

// The remembered theme: public/boot.js (a plain script linked from index.html, which sets the theme
// before the first paint) and src/shared/boot.ts (which remembers it) must use the same storage key, or
// the first paint would ignore what the app saved.

const bootScript = readFileSync(new URL("../public/boot.js", import.meta.url), "utf8");

/** Runs boot.js as the page would, with a storage holding `stored`; returns the root attributes and the custom properties it set. */
function rootWith(stored: Record<string, string>): { dataset: Record<string, string>; style: Record<string, string> } {
  const dataset: Record<string, string> = {};
  const style: Record<string, string> = {};
  runInNewContext(bootScript, {
    localStorage: { getItem: (key: string) => stored[key] ?? null },
    document: { documentElement: { dataset, style: { setProperty: (name: string, value: string) => void (style[name] = value) } } },
  });
  return { dataset, style };
}

/** The root attributes boot.js set. */
const attributesWith = (stored: Record<string, string>): Record<string, string> => rootWith(stored).dataset;

/** The theme boot.js set. */
const paintWith = (stored: Record<string, string>): string | undefined => attributesWith(stored).theme;

/** Runs `run` with a `localStorage` that writes into `stored`. */
function withStorage(stored: Record<string, string>, run: () => void): void {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { setItem: (key: string, value: string) => void (stored[key] = value), getItem: (key: string) => stored[key] ?? null },
  });
  try {
    run();
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
}

test("boot.js reads the keys that boot.ts writes, and knows exactly the palettes of palettes.ts", () => {
  const keys = [...bootScript.matchAll(/getItem\(\s*"([^"]+)"\s*\)/g)].map((match) => match[1]);
  assert.deepEqual(keys, [THEME_KEY, PALETTE_KEYS.darkPalette, PALETTE_KEYS.lightPalette, GLASS_KEYS.glass, GLASS_KEYS.window, GLASS_KEYS.native]);
  assert.equal(THEME_KEY, "imperium.theme");
  // One list for both attributes: a colour has a palette in each theme.
  const list = /const colours = \[([^\]]*)\];/.exec(bootScript)?.[1] ?? "";
  const names = [...list.matchAll(/"([\w-]+)"/g)].map((name) => name[1]);
  assert.deepEqual(names, Object.keys(DARK_PALETTES));
  assert.deepEqual(names, Object.keys(LIGHT_PALETTES));
});

test("the first paint wears the palettes rememberPalettes stored, and a name it does not know is left to the default", () => {
  const stored: Record<string, string> = {};
  withStorage(stored, () => {
    rememberTheme("light");
    rememberPalettes({ darkPalette: "orange", lightPalette: "orange" });
    assert.deepEqual(attributesWith(stored), { theme: "light", dark: "orange", light: "orange" });
    // What main.tsx then sets from the same keys, before the settings load.
    assert.deepEqual(bootPalettes((key) => localStorage.getItem(key)), { darkPalette: "orange", lightPalette: "orange" });
  });
  // A name from before the colour table (the settings have not moved yet) shows the default.
  const older = { [PALETTE_KEYS.darkPalette]: "ember", [PALETTE_KEYS.lightPalette]: "peach" };
  assert.deepEqual(attributesWith(older), {});
  assert.deepEqual(bootPalettes((key) => older[key] ?? null), DEFAULT_PALETTES);
  // A palette a later version saved, markup, or nothing: boot.js sets no attribute and tokens.css shows the default.
  const odd = { [PALETTE_KEYS.darkPalette]: "</script>", [PALETTE_KEYS.lightPalette]: "sunset" };
  assert.deepEqual(attributesWith(odd), {});
  assert.deepEqual(bootPalettes((key) => odd[key] ?? null), DEFAULT_PALETTES);
  assert.deepEqual(bootPalettes(() => null), DEFAULT_PALETTES);
});

test("a storage that refuses writes does not stop the palettes being applied", () => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      setItem: () => {
        throw new Error("blocked");
      },
    },
  });
  try {
    assert.doesNotThrow(() => rememberPalettes(DEFAULT_PALETTES));
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
});

test("the first paint follows what rememberTheme stored", () => {
  const stored: Record<string, string> = {};
  const original = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: { setItem: (key: string, value: string) => void (stored[key] = value) },
  });
  try {
    rememberTheme("dark");
    assert.equal(paintWith(stored), "dark");
    rememberTheme("light");
    assert.equal(paintWith(stored), "light");
    // "system" is remembered too, and leaves the choice to the operating system.
    rememberTheme("system");
    assert.equal(paintWith(stored), undefined);
  } finally {
    if (original) Object.defineProperty(globalThis, "localStorage", original);
    else delete (globalThis as { localStorage?: unknown }).localStorage;
  }
});

test("a storage that throws leaves the first paint alone", () => {
  const dataset: Record<string, string> = {};
  runInNewContext(bootScript, {
    localStorage: {
      getItem: () => {
        throw new Error("blocked");
      },
    },
    document: { documentElement: { dataset } },
  });
  assert.equal(dataset.theme, undefined);
});

// The two transparency sliders and the native-glass flag ride the same path: settings.ts remembers
// what is in effect, boot.js paints it, and main.rs seeds a webview that remembers nothing.

test("the first paint has the transparency rememberGlass stored, and only plain fractions get through", () => {
  const stored: Record<string, string> = {};
  withStorage(stored, () => rememberGlass({ glass: "0.8", window: "0.35", native: true }));
  assert.deepEqual(rootWith(stored), { dataset: { native: "on" }, style: { "--glass-t": "0.8", "--window-t": "0.35" } });
  // Solid (reduced transparency, or both sliders at 0) is remembered as such.
  withStorage(stored, () => rememberGlass({ glass: "0", window: "0", native: false }));
  assert.deepEqual(rootWith(stored), { dataset: {}, style: { "--glass-t": "0", "--window-t": "0" } });
  // What main.rs seeds (three decimals) is read too.
  assert.deepEqual(rootWith({ [GLASS_KEYS.glass]: "1.000", [GLASS_KEYS.window]: "0.500" }).style, { "--glass-t": "1.000", "--window-t": "0.500" });
  // Out of range, not a number, or markup: nothing is set and the stylesheet's defaults stand.
  for (const odd of ["1.5", "-0.2", "2", "0.5;color:red", "calc(1)", "", "NaN", "</style>"]) {
    assert.deepEqual(rootWith({ [GLASS_KEYS.glass]: odd, [GLASS_KEYS.window]: odd, [GLASS_KEYS.native]: odd }), { dataset: {}, style: {} }, odd);
  }
});

test("main.rs seeds every first-paint key boot.js reads from the saved settings, except the native flag", () => {
  const mainRs = readFileSync(new URL("../src-tauri/src/main.rs", import.meta.url), "utf8");
  const seed = /fn seed_script\(saved: &FirstPaint\) -> String \{([\s\S]*?)\n\}/.exec(mainRs)?.[1] ?? "";
  for (const key of [THEME_KEY, PALETTE_KEYS.darkPalette, PALETTE_KEYS.lightPalette, GLASS_KEYS.glass, GLASS_KEYS.window]) {
    assert.ok(seed.includes(`"${key}"`), `seed_script does not write ${key}`);
  }
  // The window opens solid and becomes glass only when the page asks, so "on" is never seeded.
  assert.ok(!seed.includes(GLASS_KEYS.native));
  // The palettes main.rs will write are palettes.ts's, in order; anything else in settings.json is dropped.
  const list = (name: string) => [...(new RegExp(`const ${name}: \\[&str; \\d+\\] = \\[([^\\]]*)\\]`).exec(mainRs)?.[1] ?? "").matchAll(/"([\w-]+)"/g)].map((match) => match[1]);
  assert.deepEqual(list("DARK_PALETTES"), Object.keys(DARK_PALETTES));
  assert.deepEqual(list("LIGHT_PALETTES"), Object.keys(LIGHT_PALETTES));
  assert.match(mainRs, /dark: known_palette\(\s*&DARK_PALETTES,/);
  assert.match(mainRs, /light: known_palette\(\s*&LIGHT_PALETTES,/);
  // The window is created transparent so the effect can show, and painted solid before it is shown.
  const config = JSON.parse(readFileSync(new URL("../src-tauri/tauri.conf.json", import.meta.url), "utf8"));
  assert.equal(config.app.windows[0].transparent, true);
  assert.equal(config.app.macOSPrivateApi, true);
});
