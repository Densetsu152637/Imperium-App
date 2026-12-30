// Contrast guards for packages/ui/src/styles/tokens.css (docs/07-desktop-ui.md, Theming): for both themes and
// all fourteen accents, on every opaque surface and on the worst-case composite of every glass tier,
// text meets 4.5:1 bare and under each layer a row can paint (the selected wash, hover, focus,
// press, selected-hover, selected-press), accent ink meets 4.5:1 on the accent, and the focus ring
// and control edges meet 3:1; status colours meet 4.5:1 bare and on their own soft fills. The glass worst cases follow where a tier may sit (glass.css):
// tiers 0 and 1 over the worst stop of the backdrop, tier 2 over those two composites (and over
// tier 3, for a card in a dialog), tier 3 over pure white (dark) or pure black (light).
// Run with `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

import { DEFAULT_SLIDERS, FLOOR_RISE, GLASS_LIMITS, WINDOW_SAFE_LIMIT, glassAlphas } from "../src/settings/glass.ts";
import { DARK_PALETTES, DEFAULT_PALETTES, LIGHT_PALETTES } from "../src/settings/palettes.ts";
import { readTokens } from "./tokensSource.ts";

type Rgb = [number, number, number];
type Colour = { rgb: Rgb; alpha: number };
type Rule = { selectors: string[]; order: number; vars: Map<string, string> };
type State = { theme: string; accent: string; transparency: string; dark: string; light: string; native: string };
/** The two sliders (0 to 1) and whether the window has its native effect. */
type Knobs = { glass: number; window: number; native: boolean };
const DEFAULT_KNOBS: Knobs = { glass: DEFAULT_SLIDERS.glassTransparency, window: DEFAULT_SLIDERS.windowTransparency, native: false };

const css = readTokens().replace(/\/\*[\s\S]*?\*\//g, "");

/** The stylesheet with its at-rule blocks taken out, and those blocks by their prelude (`@media (…)`). */
function splitAtRules(text: string): { top: string; blocks: { prelude: string; body: string }[] } {
  const blocks: { prelude: string; body: string }[] = [];
  let top = "";
  let index = 0;
  while (index < text.length) {
    const at = text.indexOf("@", index);
    if (at < 0) break;
    const open = text.indexOf("{", at);
    const semicolon = text.indexOf(";", at);
    if (open < 0 || (semicolon >= 0 && semicolon < open)) {
      // A statement at-rule (`@import …;`): nothing to take out.
      top += text.slice(index, at + 1);
      index = at + 1;
      continue;
    }
    let depth = 1;
    let close = open + 1;
    for (; close < text.length && depth > 0; close++) depth += text[close] === "{" ? 1 : text[close] === "}" ? -1 : 0;
    top += text.slice(index, at);
    blocks.push({ prelude: text.slice(at, open).trim(), body: text.slice(open + 1, close - 1) });
    index = close;
  }
  return { top: top + text.slice(index), blocks };
}

const parseRules = (text: string): Rule[] =>
  [...text.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map((match, order) => ({
    selectors: match[1].split(",").map((selector) => selector.trim()),
    order,
    vars: new Map([...match[2].matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)].map((decl) => [decl[1], decl[2].trim().replace(/\s+/g, " ")])),
  }));

const sheet = splitAtRules(css);
const rules = parseRules(sheet.top);

const ATTRIBUTE = /\[data-(theme|accent|transparency|dark|light|native)="([\w-]+)"\]/g;
/** `:where(…)` round attributes: they must match, and add nothing to the specificity (how a palette stays under reduced transparency). */
const WHERE = /:where\(((?:\[[^\]]+\])+)\)/g;

/**
 * `:root` with any of data-theme, data-accent, data-transparency, data-dark and data-light:
 * matches a state? Its specificity is the count of attributes outside `:where()`.
 */
function specificity(selector: string, state: State): number | null {
  const counted = selector.replace(WHERE, "");
  if (counted.replace(ATTRIBUTE, "") !== ":root") return null;
  for (const [, name, value] of selector.matchAll(ATTRIBUTE)) if (state[name as keyof State] !== value) return null;
  return [...counted.matchAll(ATTRIBUTE)].length;
}

/** A theme and its palette as one name: `dark` and `light` are the defaults, `dark:ember` and `light:peach` the others. */
const LOOKS = [
  ...Object.keys(DARK_PALETTES).map((palette) => (palette === DEFAULT_PALETTES.darkPalette ? "dark" : `dark:${palette}`)),
  ...Object.keys(LIGHT_PALETTES).map((palette) => (palette === DEFAULT_PALETTES.lightPalette ? "light" : `light:${palette}`)),
];
/** The theme of a look. */
const themeOf = (look: string): string => look.split(":")[0];

/** The custom properties in force for a state, by specificity then source order. `look` is a theme, or a theme and one of its palettes. */
function resolve(look: string, accent: string, transparency = "glass", knobs: Knobs = DEFAULT_KNOBS): Map<string, string> {
  const [theme, palette] = look.split(":");
  const state = {
    theme,
    accent,
    transparency,
    dark: theme === "dark" && palette ? palette : DEFAULT_PALETTES.darkPalette,
    light: theme === "light" && palette ? palette : DEFAULT_PALETTES.lightPalette,
    native: knobs.native ? "on" : "off",
  };
  const matched = rules
    .flatMap((rule) => {
      const found = rule.selectors.map((selector) => specificity(selector, state)).filter((value): value is number => value !== null);
      return found.length ? [{ rule, specificity: Math.max(...found) }] : [];
    })
    .sort((a, b) => a.specificity - b.specificity || a.rule.order - b.rule.order);
  const vars = new Map<string, string>();
  for (const { rule } of matched) for (const [name, value] of rule.vars) vars.set(name, value);
  // What settings.ts writes on the root's own style, which outranks every rule.
  vars.set("--glass-t", String(knobs.glass));
  vars.set("--window-t", String(knobs.window));
  return vars;
}

/** `text` with every `var(--name)` in it replaced by that token's own text, to the end. */
function expand(vars: Map<string, string>, text: string, depth = 0): string {
  assert.ok(depth < 10, `${text}: var() nests too deep`);
  return text.replace(/var\(\s*(--[\w-]+)\s*\)/g, (_, name: string) => {
    const found = vars.get(name);
    assert.ok(found !== undefined, `${name} is not defined`);
    return expand(vars, found, depth + 1);
  });
}

/** A sum of plain numbers with `+ - * /`, left to right with the usual precedence; nothing else is accepted. */
function sum(text: string): number {
  assert.match(text, /^[\d.\s+\-*/]+$/, `not a plain sum: ${text}`);
  const terms = text.replace(/\s+/g, "").replace(/(?<=[\d.])-/g, "+-").split("+");
  return terms
    .map((term) => {
      const factors = term.split(/(?=[*/])/);
      return factors.reduce((product, factor) => (factor.startsWith("/") ? product / Number(factor.slice(1)) : product * Number(factor.replace(/^\*/, ""))), 1);
    })
    .reduce((total, term) => total + term, 0);
}

/** The arithmetic the stylesheet does, innermost first: `calc(…)` of plain sums, and `max(…)` and `min(…)` of numbers. */
function evaluate(text: string): string {
  const step = text.replace(/\b(calc|max|min)\(([^()]*)\)/, (_, fn: string, inside: string) => {
    if (fn === "calc") return String(sum(inside));
    const values = inside.split(",").map((part) => sum(part));
    return String(fn === "max" ? Math.max(...values) : Math.min(...values));
  });
  return step === text ? text : evaluate(step);
}

/** A token's value as the browser computes it: every `var()` followed and every `calc()` done. */
function value(vars: Map<string, string>, name: string): string {
  const found = vars.get(name);
  assert.ok(found !== undefined, `${name} is not defined`);
  return evaluate(expand(vars, found));
}

function parseColour(text: string, name: string): Colour {
  const hex = /^#([0-9a-f]{6})$/i.exec(text);
  if (hex) {
    const n = Number.parseInt(hex[1], 16);
    return { rgb: [(n >> 16) & 255, (n >> 8) & 255, n & 255], alpha: 1 };
  }
  const fn = /^rgb\(\s*(\d+)\s+(\d+)\s+(\d+)(?:\s*\/\s*([\d.]+))?\s*\)$/.exec(text);
  assert.ok(fn, `${name}: cannot read ${text}`);
  return { rgb: [Number(fn[1]), Number(fn[2]), Number(fn[3])], alpha: fn[4] === undefined ? 1 : Number(fn[4]) };
}

/** `top` painted over an opaque colour. Not rounded, so a composite of composites carries no rounding error. */
const over = (top: Colour, under: Rgb): Rgb => top.rgb.map((c, i) => c * top.alpha + under[i] * (1 - top.alpha)) as Rgb;
const channel = (c: number) => {
  const s = c / 255;
  return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
};
const luminance = ([r, g, b]: Rgb) => 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
function ratio(a: Rgb, b: Rgb): number {
  const [x, y] = [luminance(a), luminance(b)];
  return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05);
}
const hexOf = (rgb: Rgb) => `#${rgb.map((c) => Math.round(c).toString(16).padStart(2, "0")).join("")}`;

test("the contrast helpers match known ratios", () => {
  assert.equal(ratio([255, 255, 255], [0, 0, 0]).toFixed(1), "21.0");
  assert.equal(ratio([119, 119, 119], [255, 255, 255]).toFixed(2), "4.48");
  assert.deepEqual(over({ rgb: [255, 255, 255], alpha: 0.5 }, [0, 0, 0]), [127.5, 127.5, 127.5]);
  assert.equal(hexOf([127.5, 0, 255]), "#8000ff");
});

test("at-rule blocks are read apart from the root rules", () => {
  const split = splitAtRules(`:root { --a: 1; } @media (x) { :root { --a: 2; } .b { c: d; } } :root[data-theme="light"] { --a: 3; }`);
  assert.deepEqual(split.blocks.map((block) => block.prelude), ["@media (x)"]);
  assert.deepEqual(parseRules(split.top).map((rule) => rule.vars.get("--a")), ["1", "3"]);
  assert.equal(parseRules(split.blocks[0].body)[0].vars.get("--a"), "2");
});

/** Every accent of settings.ts, each defined for both themes in tokens.css. */
const ACCENTS = (() => {
  // settings.ts pulls in browser-only modules, so read the table's keys from its source instead of importing it.
  const source = readFileSync(new URL("../src/settings/settings.ts", import.meta.url), "utf8");
  const table = /export const ACCENTS[^=]*=\s*\{([\s\S]*?)\n\};/.exec(source);
  assert.ok(table, "settings.ts no longer exports an ACCENTS table");
  return [...table[1].matchAll(/^\s{2}([a-z][\w]*):\s*\{/gm)].map((match) => match[1]);
})();

test("tokens.css defines exactly the accents of settings.ts, each for both themes; white is the default", () => {
  const dark = new Set([...css.matchAll(/(?<!\])\[data-accent="([\w-]+)"\]\s*[{,]/g)].map((match) => match[1]));
  assert.deepEqual([...dark].sort(), [...ACCENTS].sort());
  assert.equal(ACCENTS.length, 14);
  for (const accent of ACCENTS) assert.ok(css.includes(`:root[data-theme="light"][data-accent="${accent}"]`), accent);
  // No data-accent on the root yet (before settings.ts runs): the white accent's values.
  for (const theme of ["dark", "light"]) {
    for (const name of ["--accent", "--accent-hover", "--accent-soft", "--selected-hover", "--selected-press", "--accent-text", "--accent-text", "--focus"]) {
      assert.equal(resolve(theme, "").get(name), resolve(theme, "white").get(name), `${theme} ${name}`);
    }
  }
  assert.equal(resolve("dark", "white").get("--accent"), "#ffffff");
  // Blue is the default background, so the white accent draws as blue's ink; violet keeps the ink it had as lilac.
  assert.equal(resolve("light", "white").get("--accent"), "#00304a");
  assert.equal(resolve("light:violet", "white").get("--accent"), "#2a1a66");
});

// ---- the backdrop and the glass composites ---------------------------------------------------------

/** Pure white and pure black: the brightest and darkest a desktop behind a native-glass window can be. */
const DESKTOPS: Record<string, Rgb> = { white: [255, 255, 255], black: [0, 0, 0] };

/** The backdrop's ground: its last layer, the only one that thins to let the desktop through. */
const GROUND = /linear-gradient\(160deg,[^)]*\)[^)]*\)[^)]*\)\s*$/;

/**
 * Every colour stop of the backdrop's gradients; `transparent` stops paint nothing. A light's stop
 * counts as opaque (it can only be mixed with what is under it); a stop of the ground is painted
 * over `desktop` at its own alpha, which is 1 unless the window is native glass.
 */
function backdropStops(vars: Map<string, string>, label: string, desktop: Rgb = DESKTOPS.white): Rgb[] {
  const backdrop = value(vars, "--backdrop");
  const ground = GROUND.exec(backdrop)?.[0] ?? "";
  const stops = (text: string) => [...text.matchAll(/#[0-9a-f]{6}\b|rgb\([^)]*\)/gi)].map((match) => parseColour(match[0], `${label} --backdrop stop`));
  return [...stops(backdrop.slice(0, backdrop.length - ground.length)).map((stop) => stop.rgb), ...stops(ground).map((stop) => over(stop, desktop))];
}

/**
 * The colour no pixel of the backdrop can be brighter than (dark) or darker than (light): the
 * extreme of each channel over every stop. Gradients and their layers only ever mix stops, so
 * every pixel lies between the stops channel by channel.
 */
function worstBackdrop(stops: Rgb[], theme: string): Rgb {
  const pick = themeOf(theme) === "dark" ? Math.max : Math.min;
  return [0, 1, 2].map((i) => pick(...stops.map((stop) => stop[i]))) as Rgb;
}

type Row = { name: string; rgb: Rgb };

/** The opaque surfaces text sits on, and the worst composite of each glass tier where it may sit. */
function rows(vars: Map<string, string>, theme: string, label: string, desktop: Rgb = DESKTOPS.white): Row[] {
  const get = (name: string) => parseColour(value(vars, name), `${label} ${name}`);
  const opaque = ["--bg", "--surface", "--surface-raised", "--surface-sunken", "--surface-overlay", "--code-bg"].map((name) => {
    const colour = get(name);
    assert.equal(colour.alpha, 1, `${label} ${name} must be opaque`);
    return { name, rgb: colour.rgb };
  });
  const stops = backdropStops(vars, label, desktop);
  // A flat backdrop (reduced transparency) is --bg.
  const behind = stops.length ? worstBackdrop(stops, theme) : get("--bg").rgb;
  const far: Rgb = themeOf(theme) === "dark" ? [255, 255, 255] : [0, 0, 0];
  const glass0 = over(get("--glass-0"), behind);
  const glass1 = over(get("--glass-1"), behind);
  const glass3 = over(get("--glass-3"), far);
  return [
    ...opaque,
    { name: "glass 0 over the backdrop's worst stop", rgb: glass0 },
    { name: "glass 1 over the backdrop's worst stop", rgb: glass1 },
    { name: "glass 2 on glass 0", rgb: over(get("--glass-2"), glass0) },
    { name: "glass 2 on glass 1", rgb: over(get("--glass-2"), glass1) },
    { name: "glass 3 over anything", rgb: glass3 },
    { name: "glass 2 on glass 3 (a card in a dialog)", rgb: over(get("--glass-2"), glass3) },
  ];
}

for (const theme of LOOKS) {
  test(`${theme} theme: no backdrop stop is outside --backdrop-lo and --backdrop-hi`, () => {
    const vars = resolve(theme, "white");
    const lo = parseColour(value(vars, "--backdrop-lo"), "--backdrop-lo").rgb;
    const hi = parseColour(value(vars, "--backdrop-hi"), "--backdrop-hi").rgb;
    const stops = backdropStops(vars, theme);
    assert.ok(stops.length >= 4, "the backdrop's stops were not read");
    for (const stop of stops) {
      for (const i of [0, 1, 2]) assert.ok(stop[i] >= lo[i] && stop[i] <= hi[i], `${hexOf(stop)} is outside ${hexOf(lo)} to ${hexOf(hi)}`);
    }
    // The bound the composites are computed from is the one the tokens declare.
    assert.deepEqual(worstBackdrop(stops, theme), themeOf(theme) === "dark" ? hi : lo);
  });
}

test("the glass composites are the plan's worst cases", () => {
  const composites = (theme: string) => Object.fromEntries(rows(resolve(theme, "white"), theme, theme).slice(6, 11).map((row) => [row.name, hexOf(row.rgb)]));
  assert.deepEqual(Object.values(composites("dark")), ["#0c1a48", "#0e1e52", "#112258", "#11245c", "#1c2236"]);
  assert.deepEqual(Object.values(composites("light:violet")), ["#e5ddfb", "#e4dcfb", "#f5f3fe", "#f5f2fd", "#ebebeb"]);
});

// ---- text, focus and edges on every row -------------------------------------------------------------

const TEXTS = ["--text", "--text-muted", "--text-subtle"];
/** What a row paints over its surface: the selected wash, the state layers, and the layers that replace the wash. */
const LAYERS = ["--accent-soft", "--state-hover", "--state-focus", "--state-press", "--selected-hover", "--selected-press"];
/** The layers a selected row paints; accent-coloured text sits on these. */
const SELECTED_LAYERS = ["--accent-soft", "--selected-hover", "--selected-press"];

/** Every contrast requirement that fails in a state, described. */
function failures(theme: string, accent: string, transparency: string, knobs: Knobs = DEFAULT_KNOBS, desktop: Rgb = DESKTOPS.white): string[] {
  const label = `${theme}/${accent}/${transparency}`;
  const vars = resolve(theme, accent, transparency, knobs);
  const get = (name: string) => parseColour(value(vars, name), `${label} ${name}`);
  const found: string[] = [];
  const need = (what: string, actual: number, minimum: number) => {
    if (actual < minimum) found.push(`${what} is ${actual.toFixed(2)}:1, under ${minimum}:1`);
  };
  for (const row of rows(vars, theme, label, desktop)) {
    for (const text of TEXTS) {
      need(`${text} on ${row.name}`, ratio(get(text).rgb, row.rgb), 4.5);
      for (const layer of LAYERS) need(`${text} on ${layer} over ${row.name}`, ratio(get(text).rgb, over(get(layer), row.rgb)), 4.5);
    }
    need(`--accent-text on ${row.name}`, ratio(get("--accent-text").rgb, row.rgb), 4.5);
    for (const layer of SELECTED_LAYERS) need(`--accent-text on ${layer} over ${row.name}`, ratio(get("--accent-text").rgb, over(get(layer), row.rgb)), 4.5);
    for (const status of ["--danger", "--ok", "--warn", "--link"]) need(`${status} on ${row.name}`, ratio(get(status).rgb, row.rgb), 4.5);
    // A notice or badge writes its status colour on that colour's own soft fill.
    for (const status of ["--danger", "--ok", "--warn"]) {
      need(`${status} on ${status}-soft over ${row.name}`, ratio(get(status).rgb, over(get(`${status}-soft`), row.rgb)), 4.5);
    }
    need(`--focus on ${row.name}`, ratio(get("--focus").rgb, row.rgb), 3);
    // The accent as a graphic on its own (a checked control, a selected bar, a meter): 3:1 against the surface.
    need(`--accent-strong on ${row.name}`, ratio(get("--accent-strong").rgb, row.rgb), 3);
    need(`--border-control on ${row.name}`, ratio(get("--border-control").rgb, row.rgb), 3);
  }
  need("--accent-ink on --accent", ratio(get("--accent-ink").rgb, get("--accent").rgb), 4.5);
  need("--accent-ink on --accent-hover", ratio(get("--accent-ink").rgb, get("--accent-hover").rgb), 4.5);
  return found;
}

for (const theme of LOOKS) {
  for (const accent of ACCENTS) {
    for (const transparency of ["glass", "reduced"]) {
      test(`${theme} theme, ${accent} accent, ${transparency}: text, accent text, ink, status, focus and control edges are readable`, () => {
        assert.deepEqual(failures(theme, accent, transparency), []);
      });
    }
  }
}

test("the weakest cells are the plan's: subtle text on a selected, pressed row", () => {
  const cell = (theme: string, rowName: string) => {
    const vars = resolve(theme, "white");
    const row = rows(vars, theme, theme).find((candidate) => candidate.name === rowName);
    assert.ok(row, rowName);
    const subtle = parseColour(value(vars, "--text-subtle"), "--text-subtle").rgb;
    return ratio(subtle, over(parseColour(value(vars, "--selected-press"), "--selected-press"), row.rgb)).toFixed(2);
  };
  // The weakest row of each default palette: a card on a rail over the brightest glow (dark), a rail over the deepest glow (light).
  const weakest = (theme: string) => {
    const vars = resolve(theme, "white");
    const names = rows(vars, theme, theme).map((row) => row.name);
    return names.reduce((worst, name) => (Number(cell(theme, name)) < Number(cell(theme, worst)) ? name : worst));
  };
  assert.deepEqual([weakest("dark"), cell("dark", weakest("dark"))], ["glass 2 on glass 3 (a card in a dialog)", "5.05"]);
  // Violet light is the former lilac, unchanged.
  assert.deepEqual([weakest("light:violet"), cell("light:violet", weakest("light:violet"))], ["glass 1 over the backdrop's worst stop", "5.24"]);
});

// A secondary mark at rest (a hover-revealed tool, a placeholder) is drawn at --opacity-rest and
// must still be found: 3:1, as a meaningful icon. The other two opacities are for things that need
// not be read (disabled, a drag source).
for (const theme of LOOKS) {
  for (const transparency of ["glass", "reduced"]) {
    test(`${theme} theme, ${transparency}: the weakest text colour at --opacity-rest keeps 3:1 on every row`, () => {
      const vars = resolve(theme, "white", transparency);
      const rest = Number(value(vars, "--opacity-rest"));
      assert.ok(rest > 0 && rest < 1, "--opacity-rest is a fraction");
      assert.ok(Number(value(vars, "--opacity-disabled")) < rest && Number(value(vars, "--opacity-faint")) < Number(value(vars, "--opacity-disabled")));
      const subtle = parseColour(value(vars, "--text-subtle"), "--text-subtle").rgb;
      const problems: string[] = [];
      for (const row of rows(vars, theme, theme)) {
        const actual = ratio(over({ rgb: subtle, alpha: rest }, row.rgb), row.rgb);
        if (actual < 3) problems.push(`--text-subtle at --opacity-rest on ${row.name} is ${actual.toFixed(2)}:1, under 3:1`);
      }
      assert.deepEqual(problems, []);
    });
  }
}

test("a check that finds nothing would prove nothing: a dimmed subtle text is reported", () => {
  const original = rules[0].vars.get("--text-subtle");
  assert.ok(original);
  rules[0].vars.set("--text-subtle", "#7f89a6");
  try {
    assert.ok(failures("dark", "white", "glass").some((failure) => failure.startsWith("--text-subtle on")));
  } finally {
    rules[0].vars.set("--text-subtle", original);
  }
  assert.deepEqual(failures("dark", "white", "glass"), []);
});

// ---- the two sliders ---------------------------------------------------------------------------------------
//
// Window transparency (the share of the backdrop's ground given up to the desktop behind a
// native-glass window) and glass transparency (how thin the panes are) are independent. Up to
// the window slider's safe limit every combination must stay readable whatever is behind the
// window, so each palette and accent is checked at the corners and midpoints of both ranges, with
// a pure white and a pure black desktop behind the ground. Past the safe limit the user chose
// less (docs/22, an owner-approved exception): the last test below says exactly what still holds.

const STEPS = [0, 0.5, 1];
/** The window slider's safe range: solid, half way to the limit, the limit. */
const SAFE_WINDOW = STEPS.map((step) => step * WINDOW_SAFE_LIMIT);
/** Past the limit, in steps to the top, where no ground is left at all. */
const BEYOND_WINDOW = [WINDOW_SAFE_LIMIT + 0.05, 0.25, 0.3, 0.35, 0.4, 0.5, 0.6, 0.75, 0.9, 1];

for (const theme of LOOKS) {
  test(`${theme}: readable at every corner and midpoint of the two sliders up to the safe limit, over a white and a black desktop`, () => {
    const found: string[] = [];
    for (const window of SAFE_WINDOW) {
      for (const glass of STEPS) {
        for (const [name, desktop] of Object.entries(DESKTOPS)) {
          for (const accent of ACCENTS) {
            for (const failure of failures(theme, accent, "glass", { glass, window, native: true }, desktop)) {
              found.push(`window ${window}, glass ${glass}, ${name} desktop, ${accent}: ${failure}`);
            }
          }
        }
      }
    }
    assert.deepEqual(found.slice(0, 12), [], `${found.length} failures`);
  });
}

/** The lowest ratio of a text colour, bare, over every row a pane or card can be, at one setting. */
function lowestOnPanes(theme: string, text: string, knobs: Knobs): number {
  const vars = resolve(theme, "white", "glass", knobs);
  const colour = parseColour(value(vars, text), text).rgb;
  return Math.min(...Object.values(DESKTOPS).flatMap((desktop) => rows(vars, theme, theme, desktop).map((row) => ratio(colour, row.rgb))));
}

for (const theme of LOOKS) {
  test(`${theme}: past the window slider's safe limit body text still reads, and nothing more is promised`, () => {
    const weakest = { muted: 99, subtle: 99 };
    for (const window of BEYOND_WINDOW) {
      for (const glass of STEPS) {
        const knobs = { glass, window, native: true };
        // What holds: body text at 4.5:1 on every pane, card and floating surface, over a white and a black desktop.
        const body = lowestOnPanes(theme, "--text", knobs);
        assert.ok(body >= 4.5, `window ${window}, glass ${glass}: --text is ${body.toFixed(2)}:1`);
        weakest.muted = Math.min(weakest.muted, lowestOnPanes(theme, "--text-muted", knobs));
        weakest.subtle = Math.min(weakest.subtle, lowestOnPanes(theme, "--text-subtle", knobs));
      }
    }
    // What does not: secondary text falls under 4.5:1 at the top of the range (it stays above 3:1),
    // and accent-coloured text, status colours, state layers and control edges are not checked
    // at all there. If these ever pass 4.5:1 the safe limit can move up: this assertion says so.
    assert.ok(weakest.subtle < 4.5, `${theme}: subtle text now holds 4.5:1 past the limit (${weakest.subtle.toFixed(2)}): raise WINDOW_SAFE_LIMIT`);
    assert.ok(weakest.muted >= 3 && weakest.subtle >= 3, `${theme}: secondary text fell under 3:1 (${weakest.muted.toFixed(2)}, ${weakest.subtle.toFixed(2)})`);
  });
}

test("the stylesheet's slider limits are glass.ts's, and its alphas are what glassAlphas computes", () => {
  const numbers = (vars: Map<string, string>, name: string) => [...(vars.get(name) ?? "").matchAll(/(?<![\w-])\d*\.\d+|(?<![\w-])\d+(?![\w-])/g)].map((match) => Number(match[0]));
  for (const theme of ["dark", "light"] as const) {
    const vars = resolve(theme, "white", "glass", { glass: 1, window: 1, native: true });
    // `max(calc(1 - var(--glass-t) * LIMIT), var(--glass-floor))`: the numbers are 1 and the limit.
    assert.deepEqual([0, 1, 2, 3].map((tier) => numbers(vars, `--glass-${tier}-alpha`)[1]), [...GLASS_LIMITS[theme].tiers], `${theme} tiers`);
    // `min(FLOOR, calc(RISE * max(0, calc(var(--window-t) - SAFE))))`.
    assert.deepEqual(numbers(vars, "--glass-floor"), [GLASS_LIMITS[theme].floor, FLOOR_RISE, 0, WINDOW_SAFE_LIMIT], `${theme} floor`);
    for (const window of [...SAFE_WINDOW, ...BEYOND_WINDOW]) {
      for (const glass of STEPS) {
        const at = resolve(theme, "white", "glass", { glass, window, native: true });
        const alphas = glassAlphas(theme, { windowTransparency: window, glassTransparency: glass });
        assert.deepEqual([0, 1, 2, 3].map((tier) => parseColour(value(at, `--glass-${tier}`), "glass").alpha.toFixed(3)), alphas.tiers.map((alpha) => alpha.toFixed(3)), `${theme} window ${window} glass ${glass}`);
        assert.equal(Number(value(at, "--backing-alpha")).toFixed(6), alphas.backing.toFixed(6));
      }
    }
    // Without a native effect the ground stays opaque and the panes have no floor, wherever the window slider is.
    const solid = resolve(theme, "white", "glass", { glass: 1, window: 1, native: false });
    assert.deepEqual([value(solid, "--backing-alpha"), value(solid, "--glass-floor")], ["1", "0"]);
    // The defaults in the stylesheet (before settings.ts runs) are glass.ts's, and the default window setting is inside the safe range.
    const sheetDefault = (name: string) => rules.find((rule) => rule.selectors.includes(":root") && rule.vars.has(name))?.vars.get(name);
    assert.deepEqual([sheetDefault("--glass-t"), sheetDefault("--window-t")], [String(DEFAULT_SLIDERS.glassTransparency), String(DEFAULT_SLIDERS.windowTransparency)]);
    assert.ok(DEFAULT_SLIDERS.windowTransparency <= WINDOW_SAFE_LIMIT);
  }
});

test("reduced transparency is solid at every slider setting: no desktop, no thin pane", () => {
  for (const theme of LOOKS) {
    const vars = resolve(theme, "white", "reduced", { glass: 1, window: 1, native: true });
    assert.equal(value(vars, "--backing-alpha"), "1", theme);
    for (const token of ["--glass-0", "--glass-1", "--glass-2", "--glass-3"]) assert.equal(parseColour(value(vars, token), token).alpha, 1, `${theme} ${token}`);
  }
});

// ---- reduced transparency and forced colours -----------------------------------------------------------

const GLASS = ["--glass-0", "--glass-1", "--glass-2", "--glass-3"];
/** Each glass token's opaque partner in reduced mode. */
const PARTNER: Record<string, string> = { "--glass-0": "--surface", "--glass-1": "--surface", "--glass-2": "--surface-raised", "--glass-3": "--surface-overlay" };

for (const theme of LOOKS) {
  test(`${theme} theme: glass is translucent, and reduced transparency makes every tier its opaque surface`, () => {
    const glass = resolve(theme, "white", "glass");
    const reduced = resolve(theme, "white", "reduced");
    for (const token of GLASS) {
      const tint = parseColour(value(glass, token), token);
      assert.ok(tint.alpha < 1, `${token} is a tint in glass mode`);
      const flat = parseColour(value(reduced, token), token);
      assert.equal(flat.alpha, 1, `${token} is opaque in reduced mode`);
      assert.deepEqual(flat.rgb, parseColour(value(reduced, PARTNER[token]), PARTNER[token]).rgb, `${token} is ${PARTNER[token]} in reduced mode`);
    }
    // Only tier 3 may have anything behind it, so only it is near-opaque.
    assert.ok(parseColour(value(glass, "--glass-3"), "--glass-3").alpha >= 0.9);
    assert.equal(value(reduced, "--backdrop"), "none");
    assert.equal(value(reduced, "--glass-blur-3"), "0px");
    assert.equal(value(reduced, "--glass-edge"), value(reduced, "--border-strong"));
  });
}

test("forced colours set what reduced transparency sets, for any theme", () => {
  const reduced = rules.find((rule) => rule.selectors.includes(`:root[data-transparency="reduced"]`));
  assert.ok(reduced, "no reduced-transparency rule");
  const block = sheet.blocks.find((candidate) => /forced-colors:\s*active/.test(candidate.prelude));
  assert.ok(block, "no forced-colours block");
  const forced = parseRules(block.body);
  assert.equal(forced.length, 1);
  // `:root[data-theme]` outranks the light theme's own glass tokens.
  assert.deepEqual(forced[0].selectors, [":root", ":root[data-theme]"]);
  assert.deepEqual([...forced[0].vars], [...reduced.vars]);
  assert.deepEqual([...reduced.vars.keys()].filter((name) => name.startsWith("--glass-") || name === "--backdrop").sort(), ["--backdrop", ...GLASS, "--glass-blur-3", "--glass-edge", "--glass-shine"].sort());
});

// A raised surface is a step lighter than the pane it sits on wherever the backdrop is (docs/22,
// Surfaces and elevation): at the backdrop's brightest and darkest stop, in every palette.
for (const look of LOOKS) {
  test(`${look}: tier 2 is lighter than the tier 1 pane under it at both ends of the backdrop, wherever the glass slider is`, () => {
    for (const glass of [0, 0.5, 1]) {
      const vars = resolve(look, "white", "glass", { glass, window: 0, native: false });
      const get = (name: string) => parseColour(value(vars, name), `${look} ${name}`);
      for (const end of ["--backdrop-lo", "--backdrop-hi"]) {
        const pane = over(get("--glass-1"), get(end).rgb);
        const card = over(get("--glass-2"), pane);
        // Strictly lighter where the pane is at its worst; a white card on a white pane can only match it.
        const worst = themeOf(look) === "dark" && end === "--backdrop-hi";
        assert.ok(worst ? luminance(card) > luminance(pane) : luminance(card) >= luminance(pane), `glass ${glass}, over ${end}: the card ${hexOf(card)} is not lighter than its pane ${hexOf(pane)}`);
      }
      if (themeOf(look) === "light" && glass > 0) assert.ok(get("--glass-2").alpha > get("--glass-1").alpha, "a white card is the more opaque sheet");
    }
  });
}

test("the composer is docked, so no floating tier 2 token exists", () => {
  assert.ok(!css.includes("--glass-2-float"));
  assert.ok(!css.includes("--glass-blur-2"));
});

// ---- the context breakdown's data colours ------------------------------------------------------------------

for (const look of LOOKS.filter((candidate) => themeOf(candidate) === "dark")) {
  test(`${look}: each context-breakdown colour stands 3:1 off every surface it can be drawn on`, () => {
    const vars = resolve(look, "white");
    const problems: string[] = [];
    for (const [name, text] of vars) {
      if (!name.startsWith("--ctx-") || text.startsWith("var(")) continue;
      const colour = parseColour(text, name).rgb;
      for (const row of rows(vars, look, look)) {
        const actual = ratio(colour, row.rgb);
        if (actual < 3) problems.push(`${name} on ${row.name} is ${actual.toFixed(2)}:1, under 3:1`);
      }
    }
    assert.deepEqual(problems, []);
  });
}

test("every palette of settings/palettes.ts is a token set here, and its picker entry shows its own --bg and glow", () => {
  // Fourteen colours, each with a palette in both themes; blue is each theme's own block.
  assert.equal(LOOKS.length, 28);
  assert.equal(DEFAULT_PALETTES.darkPalette, "blue");
  assert.ok(LOOKS.includes("dark") && LOOKS.includes("light"));
  const selected = (attribute: string) => new Set([...css.matchAll(new RegExp(`\\[data-${attribute}="([\\w-]+)"\\]`, "g"))].map((match) => match[1]));
  // The default of each theme is the theme's own block: only the others are keyed on the attribute.
  assert.deepEqual([...selected("dark")].sort(), Object.keys(DARK_PALETTES).filter((name) => name !== DEFAULT_PALETTES.darkPalette).sort());
  assert.deepEqual([...selected("light")].sort(), Object.keys(LIGHT_PALETTES).filter((name) => name !== DEFAULT_PALETTES.lightPalette).sort());
  for (const [name, info] of Object.entries(DARK_PALETTES)) {
    const vars = resolve(name === DEFAULT_PALETTES.darkPalette ? "dark" : `dark:${name}`, "white");
    assert.deepEqual([value(vars, "--bg"), value(vars, "--backdrop-hi"), value(vars, "--backdrop-lo")], [info.bg, info.glow, info.base], name);
  }
  for (const [name, info] of Object.entries(LIGHT_PALETTES)) {
    const vars = resolve(name === DEFAULT_PALETTES.lightPalette ? "light" : `light:${name}`, "white");
    assert.deepEqual([value(vars, "--bg"), value(vars, "--backdrop-lo")], [info.bg, info.glow], name);
    const ground = parseColour(/linear-gradient\(160deg, (rgb\([^)]*\))/.exec(value(vars, "--backdrop"))?.[1] ?? "", `${name}: the backdrop's ground`);
    assert.equal(hexOf(ground.rgb), info.base, `${name}: the backdrop's ground`);
  }
});

test("a palette of one theme changes nothing in the other, and a coloured accent keeps its own values on every palette", () => {
  const withPalette = (theme: string, dark: string, light: string) => {
    // What resolve does, with the other theme's palette set too (both attributes are always on the root).
    const state = { theme, accent: "cyan", transparency: "glass", dark, light };
    const matched = rules
      .flatMap((rule) => {
        const found = rule.selectors.map((selector) => specificity(selector, state)).filter((weight): weight is number => weight !== null);
        return found.length ? [{ rule, weight: Math.max(...found) }] : [];
      })
      .sort((a, b) => a.weight - b.weight || a.rule.order - b.rule.order);
    return new Map(matched.flatMap(({ rule }) => [...rule.vars]));
  };
  assert.deepEqual([...withPalette("light", "orange", "violet")], [...withPalette("light", "blue", "violet")]);
  assert.deepEqual([...withPalette("dark", "blue", "orange")], [...withPalette("dark", "blue", "violet")]);
  for (const light of Object.keys(LIGHT_PALETTES)) assert.equal(withPalette("light", "blue", light).get("--accent"), "#0a7186", light);
});

// ---- the tokens a mod frame is built with ------------------------------------------------------------------

test("a mod frame's tokens are opaque in every theme, accent and transparency, and never a glass tint", () => {
  // ModFrame.tsx is a browser module: read the token list from its source.
  const source = readFileSync(new URL("../src/mods/ModFrame.tsx", import.meta.url), "utf8");
  const list = /const THEME_TOKENS = \[([^\]]*)\]/.exec(source);
  assert.ok(list, "ModFrame.tsx no longer lists THEME_TOKENS");
  const tokens = [...list[1].matchAll(/"(--[\w-]+)"/g)].map((match) => match[1]);
  assert.deepEqual(tokens, ["--bg", "--panel", "--fg", "--muted", "--border", "--accent", "--ok", "--danger", "--space", "--radius"]);
  /** Every token a value reads, followed through. */
  const reads = (vars: Map<string, string>, name: string, seen = new Set<string>()): Set<string> => {
    for (const match of (vars.get(name) ?? "").matchAll(/var\(\s*(--[\w-]+)/g)) {
      if (!seen.has(match[1])) reads(vars, match[1], seen.add(match[1]));
    }
    return seen;
  };
  for (const theme of LOOKS) {
    for (const accent of ACCENTS) {
      for (const transparency of ["glass", "reduced"]) {
        const vars = resolve(theme, accent, transparency);
        for (const token of tokens) {
          const label = `${theme}/${accent}/${transparency} ${token}`;
          assert.ok(vars.has(token), `${label} is not defined`);
          for (const read of reads(vars, token)) assert.ok(!/^--(glass|backdrop)/.test(read), `${label} reads ${read}`);
          // Lengths are not colours; the border is a hairline with alpha by design (it draws on the frame's own opaque panel).
          if (token === "--space" || token === "--radius" || token === "--border") continue;
          assert.equal(parseColour(value(vars, token), label).alpha, 1, `${label} must be opaque`);
        }
      }
    }
  }
});

// The Files viewer (panels.css, `.files-viewer`): syntax colours sit on the sunken surface, on the
// active-surface wash that marks the requested line, and under a search match; every text colour
// also holds under the selection's accent wash.
for (const theme of LOOKS) {
  for (const accent of ACCENTS) {
    test(`${theme} theme, ${accent} accent: the file viewer's syntax colours and markers are readable`, () => {
      const vars = resolve(theme, accent);
      const get = (name: string) => parseColour(value(vars, name), `${theme}/${accent} ${name}`);
      const sunken = get("--surface-sunken").rgb;
      const lineWash = over(get("--surface-active"), sunken);
      const matchWash = over(get("--warn-soft"), sunken);
      const selectionWash = over(get("--accent-soft"), sunken);
      const failures: string[] = [];
      const need = (label: string, actual: number, minimum: number) => {
        if (actual < minimum) failures.push(`${label} is ${actual.toFixed(2)}:1, under ${minimum}:1`);
      };
      for (const text of ["--text", "--text-muted", "--accent-text", "--warn"]) {
        need(`${text} on --surface-sunken`, ratio(get(text).rgb, sunken), 4.5);
        need(`${text} on the requested line's wash`, ratio(get(text).rgb, lineWash), 4.5);
        need(`${text} on a search match`, ratio(get(text).rgb, matchWash), 4.5);
      }
      for (const text of ["--text", "--text-muted", "--accent-text"]) {
        need(`${text} on the selection's wash`, ratio(get(text).rgb, selectionWash), 4.5);
      }
      need("--warn marker edge on --surface-sunken", ratio(get("--warn").rgb, sunken), 3);
      assert.deepEqual(failures, []);
    });
  }
}


// ---- Every ink drawn on a fill ----
// Each place the CSS draws an ink token on a fill, by file and rule. A new use of an ink token that
// is not listed here fails, so a pair is never left unchecked; each listed pair is checked in every
// look, accent and transparency (text 4.5:1, a knob, tick or icon 3:1).
const INKS = ["--accent-ink", "--accent-strong-ink", "--on-ok", "--on-danger"];
const INK_USES: { file: string; selector: string; ink: string; fill: string; minimum: number }[] = [
  { file: "apps/desktop/src/styles/base.css", selector: "button.primary", ink: "--accent-ink", fill: "--accent", minimum: 4.5 },
  { file: "apps/desktop/src/styles/base.css", selector: "button.primary", ink: "--accent-ink", fill: "--accent-hover", minimum: 4.5 },
  { file: "apps/desktop/src/styles/primitives/controls.css", selector: ".switch.on .switch-knob", ink: "--accent-strong-ink", fill: "--accent-strong", minimum: 3 },
  { file: "apps/desktop/src/styles/primitives/controls.css", selector: 'input[type="checkbox"]::after', ink: "--accent-strong-ink", fill: "--accent-strong", minimum: 3 },
  { file: "apps/desktop/src/styles/primitives/badges.css", selector: ".badge.status.merged", ink: "--on-ok", fill: "--ok", minimum: 4.5 },
  { file: "apps/desktop/src/styles/session/push-to-talk.css", selector: ".composer .mic.recording", ink: "--on-danger", fill: "--danger", minimum: 3 },
];

/** Every rule outside the token files that uses an ink token: its file, selector and the ink. */
function inkUsesInCss(): { file: string; selector: string; ink: string }[] {
  const repo = new URL("../../../", import.meta.url);
  const files: string[] = [];
  const walk = (dir: URL, rel: string) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === "node_modules" || entry.name === "tokens") continue;
      const child = new URL(`${entry.name}${entry.isDirectory() ? "/" : ""}`, dir);
      if (entry.isDirectory()) walk(child, `${rel}${entry.name}/`);
      else if (entry.name.endsWith(".css")) files.push(`${rel}${entry.name}`);
    }
  };
  walk(new URL("apps/desktop/src/", repo), "apps/desktop/src/");
  walk(new URL("packages/ui/src/", repo), "packages/ui/src/");
  const found: { file: string; selector: string; ink: string }[] = [];
  for (const file of files) {
    const css = readFileSync(new URL(file, repo), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    for (const rule of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      for (const ink of INKS) {
        if (!new RegExp(`var\\(${ink}\\)`).test(rule[2])) continue;
        for (const selector of rule[1].split(",").map((part) => part.trim()).filter(Boolean)) found.push({ file, selector, ink });
      }
    }
  }
  return found;
}

test("every ink the CSS draws on a fill is a listed pair", () => {
  const unlisted = inkUsesInCss().filter((use) => !INK_USES.some((pair) => pair.file === use.file && pair.selector === use.selector && pair.ink === use.ink));
  assert.deepEqual(unlisted, [], "an ink token is drawn on a fill this test does not check: add the pair to INK_USES");
  // And the other way: every listed pair is still in the CSS, so the scan is not reading nothing.
  const uses = inkUsesInCss();
  const stale = INK_USES.filter((pair) => !uses.some((use) => use.file === pair.file && use.selector === pair.selector && use.ink === pair.ink));
  assert.deepEqual(stale, [], "a listed ink pair is no longer in the CSS");
});

for (const theme of LOOKS) {
  test(`${theme}: every listed ink is readable on its fill, for every accent and transparency`, () => {
    const found: string[] = [];
    for (const accent of ACCENTS) {
      for (const transparency of ["glass", "reduced"]) {
        const vars = resolve(theme, accent, transparency);
        const get = (name: string) => parseColour(value(vars, name), `${theme}/${accent} ${name}`).rgb;
        for (const pair of INK_USES) {
          const actual = ratio(get(pair.ink), get(pair.fill));
          if (actual < pair.minimum) found.push(`${accent}/${transparency}: ${pair.ink} on ${pair.fill} (${pair.selector}) is ${actual.toFixed(2)}:1, under ${pair.minimum}:1`);
        }
      }
    }
    assert.deepEqual(found, []);
  });
}

test("the --diag-* colours are aliases of colours guarded above", () => {
  const found = [...css.matchAll(/--diag-[a-z]+:\s*var\((--[a-z-]+)/g)].map((match) => match[1]);
  assert.deepEqual(found, ["--danger", "--warn", "--accent-text", "--text-muted"]);
});
