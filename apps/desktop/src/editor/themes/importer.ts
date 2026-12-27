// Reads a VS Code colour theme as untrusted data (D25): comments and trailing commas are allowed,
// `include` and a string `tokenColors` are not followed, and only hex colours and known style words
// get through. Nothing from the file is ever placed in CSS as written.

import { adjust, ratio, toHex, toRgb, type Rgb } from "./contrast.ts";

export const THEME_MAX_BYTES = 1024 * 1024;
export const MAX_THEMES = 20;

/** The CSS properties a theme may set, and no others. */
export const PROPERTIES = [
  "--code-bg",
  "--text",
  "--syntax-keyword",
  "--syntax-string",
  "--syntax-comment",
  "--syntax-type",
  "--diag-error",
  "--diag-warning",
] as const;
export type Property = (typeof PROPERTIES)[number];
export type Colours = Partial<Record<Property, string>>;
export type SemanticRule = { selector: string; colour: string };
export type Theme = {
  id: string;
  name: string;
  colours: Colours;
  /** The theme's `semanticTokenColors`. */
  semantic?: SemanticRule[];
  /** The colours of `SEMANTIC_FALLBACK` as this theme's scope rules give them. */
  fallback?: Record<string, string>;
  semanticHighlighting?: boolean;
};

const MAX_SEMANTIC_RULES = 500;
/** `type.modifier:language`, `*` for any type. */
const SELECTOR = /^(\*|[A-Za-z]+)(\.[A-Za-z]+)*(:[A-Za-z0-9+-]+)?$/;

/** The scopes each syntax colour stands for, most wanted first. */
export const SCOPES: Partial<Record<Property, string[]>> = {
  "--syntax-keyword": ["keyword", "storage"],
  "--syntax-string": ["string", "constant.numeric", "constant"],
  "--syntax-comment": ["comment"],
  "--syntax-type": ["entity.name.type", "support.type", "entity.name"],
};

/** For a language server's semantic tokens: the theme scope that colours each (D25). */
export const SEMANTIC_FALLBACK: Readonly<Record<string, string>> = {
  variable: "variable",
  "variable.readonly": "variable.other.constant",
  function: "entity.name.function",
  method: "entity.name.function.member",
  type: "entity.name.type",
  keyword: "keyword",
  string: "string",
  comment: "comment",
  parameter: "variable.parameter",
  property: "variable.other.property",
  class: "entity.name.type",
  struct: "entity.name.type",
  enum: "entity.name.type",
  interface: "entity.name.type",
};

export type Rule = { scope: string; colour?: string; style?: string };

/** `#rgb`, `#rrggbb` or `#rrggbbaa` as `#rrggbb`, translucency flattened on `background`; else null. */
export function hexColour(value: unknown, background = "#000000"): string | null {
  if (typeof value !== "string" || !/^#([0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(value)) return null;
  const hex = value.length === 4 ? `#${[...value.slice(1)].map((c) => c + c).join("")}` : value.toLowerCase();
  if (hex.length === 7) return hex;
  const alpha = parseInt(hex.slice(7), 16) / 255;
  const under = toRgb(background);
  return toHex(toRgb(hex).map((v, i) => v * alpha + under[i] * (1 - alpha)) as Rgb);
}

const fontStyle = (value: unknown): boolean => typeof value === "string" && value.split(" ").every((word) => ["", "italic", "bold", "underline", "strikethrough"].includes(word));

/** The rule for `scope`: the longest matching prefix wins, and the later rule on a tie. */
export function resolveScope(rules: Rule[], scope: string): Rule | undefined {
  let best: Rule | undefined;
  for (const rule of rules) {
    if (scope !== rule.scope && !scope.startsWith(`${rule.scope}.`)) continue;
    if (!best || rule.scope.length >= best.scope.length) best = rule;
  }
  return best;
}

/** JSON with `//` and block comments and trailing commas, strings left alone. */
function parseJsonc(text: string): unknown {
  const bare = text.replace(/("(?:\\.|[^"\\])*")|\/\/[^\n]*|\/\*[\s\S]*?\*\//g, (_, string: string | undefined) => string ?? " ");
  return JSON.parse(bare.replace(/("(?:\\.|[^"\\])*")|,(?=\s*[}\]])/g, (_, string: string | undefined) => string ?? ""));
}

const record = (value: unknown): Record<string, unknown> => (typeof value === "object" && value !== null && !Array.isArray(value) ? (value as Record<string, unknown>) : {});

export type Imported = { theme: Theme; report: string[] } | { theme: null; report: string[] };

export function importTheme(text: string, fileName: string): Imported {
  const refuse = (why: string): Imported => ({ theme: null, report: [why] });
  if (new TextEncoder().encode(text).length > THEME_MAX_BYTES) return refuse("The theme is over 1 MiB.");
  let file: Record<string, unknown>;
  try {
    file = record(parseJsonc(text));
  } catch {
    return refuse("The file is not a theme: it could not be read as JSON.");
  }
  const report: string[] = [];
  if ("include" in file) report.push("`include` is not followed.");
  if (typeof file.tokenColors === "string") report.push("`tokenColors` naming another file is not followed.");
  const ui = record(file.colors);
  const background = hexColour(ui["editor.background"]);
  const colours: Colours = {};
  const take = (property: Property, value: unknown) => {
    if (value === undefined) return;
    const colour = hexColour(value, background ?? "#000000");
    if (colour) colours[property] = colour;
    else report.push(`Dropped an unreadable colour for ${property}.`);
  };
  take("--code-bg", ui["editor.background"]);
  take("--text", ui["editor.foreground"]);
  take("--diag-error", ui["editorError.foreground"]);
  take("--diag-warning", ui["editorWarning.foreground"]);
  const rules: Rule[] = [];
  for (const entry of Array.isArray(file.tokenColors) ? file.tokenColors : []) {
    const { scope, settings } = record(entry);
    const scopes = typeof scope === "string" ? scope.split(",") : Array.isArray(scope) ? scope : [];
    const { foreground, fontStyle: style } = record(settings);
    if (style !== undefined && !fontStyle(style)) report.push("Dropped an unreadable font style.");
    for (const name of scopes) {
      if (typeof name !== "string") continue;
      if (name.trim().includes(" ")) report.push("Ignored a descendant selector.");
      else rules.push({ scope: name.trim(), colour: typeof foreground === "string" ? foreground : undefined });
    }
  }
  for (const [property, scopes] of Object.entries(SCOPES) as [Property, string[]][]) {
    take(property, scopes.map((scope) => resolveScope(rules, scope)?.colour).find((colour) => colour !== undefined));
  }
  const semantic: SemanticRule[] = [];
  for (const [selector, value] of Object.entries(record(file.semanticTokenColors)).slice(0, MAX_SEMANTIC_RULES)) {
    // Font styles are not followed; a rule without a colour changes nothing.
    const written = typeof value === "string" ? value : record(value).foreground;
    if (written === undefined) continue;
    const colour = hexColour(written, background ?? "#000000");
    if (colour && selector.length <= 100 && SELECTOR.test(selector)) semantic.push({ selector, colour });
    else report.push("Dropped an unreadable semantic token rule.");
  }
  const fallback = Object.fromEntries(
    Object.entries(SEMANTIC_FALLBACK).flatMap(([selector, scope]) => {
      const colour = hexColour(resolveScope(rules, scope)?.colour, background ?? "#000000");
      return colour ? [[selector, colour]] : [];
    }),
  );
  if (Object.keys(colours).length === 0) return { theme: null, report: [...report, "No usable colour was found."] };
  const name = (typeof file.name === "string" && file.name.trim() ? file.name : fileName).slice(0, 80);
  return { theme: { id: name, name, colours, semantic, fallback, semanticHighlighting: file.semanticHighlighting === true }, report: [...new Set(report)] };
}

/** The text colours under 4.5:1 on the theme's own background, changed to reach it; the rest kept. */
export function adjustForContrast(theme: Theme): Theme {
  const background = theme.colours["--code-bg"];
  if (!background) return theme;
  const colours = Object.fromEntries(
    Object.entries(theme.colours).map(([property, colour]) => [property, property === "--code-bg" ? colour : adjust(colour, [background], 4.5)]),
  ) as Colours;
  const readable = (colour: string) => adjust(colour, [background], 4.5);
  const semantic = theme.semantic?.map((rule) => ({ ...rule, colour: readable(rule.colour) }));
  const fallback = theme.fallback && Object.fromEntries(Object.entries(theme.fallback).map(([selector, colour]) => [selector, readable(colour)]));
  return { ...theme, colours, semantic, fallback };
}

export const lowContrast = (theme: Theme): boolean => {
  const background = theme.colours["--code-bg"];
  return !!background && Object.entries(theme.colours).some(([property, colour]) => property !== "--code-bg" && ratio(colour, background) < 4.5);
};

/** The stored document, every theme validated again. */
export function readThemes(value: unknown): Theme[] {
  const themes = record(value).themes;
  if (!Array.isArray(themes)) return [];
  return themes.slice(0, MAX_THEMES).flatMap((entry) => {
    const { id, name, colours, semantic, fallback, semanticHighlighting } = record(entry);
    if (typeof id !== "string" || typeof name !== "string") return [];
    const valid = PROPERTIES.flatMap((property) => {
      const colour = hexColour(record(colours)[property]);
      return colour ? [[property, colour]] : [];
    });
    const rules = (Array.isArray(semantic) ? semantic.slice(0, MAX_SEMANTIC_RULES) : []).flatMap((rule) => {
      const { selector, colour } = record(rule);
      const hex = hexColour(colour);
      return hex && typeof selector === "string" && SELECTOR.test(selector) ? [{ selector, colour: hex }] : [];
    });
    const known = Object.keys(SEMANTIC_FALLBACK).flatMap((selector) => {
      const hex = hexColour(record(fallback)[selector]);
      return hex ? [[selector, hex]] : [];
    });
    return [{ id, name, colours: Object.fromEntries(valid) as Colours, semantic: rules, fallback: Object.fromEntries(known) as Record<string, string>, semanticHighlighting: semanticHighlighting === true }];
  });
}
