// A language server's semantic tokens (66/E14b), drawn above the grammar's colours. What the server
// and the theme send is untrusted: positions are clamped to the buffer, kinds become class names
// only when they are on the list here, and the one inline style is a validated colour in
// `--syntax-token`.

import { Facet, RangeSet, RangeSetBuilder, RangeValue, StateEffect, StateField, type ChangeDesc, type Extension, type Text } from "@codemirror/state";
import { Decoration, EditorView } from "@codemirror/view";

import { hexColour, type Theme } from "../themes/importer.ts";

export type SemanticMode = "theme" | "on" | "off";
export type Token = { line: number; column: number; length: number; kind: string; modifiers: string[] };
export type TokenRange = { from: number; to: number; kind: string; modifiers: string[] };
/** How tokens are coloured: by an imported theme's rules, or by the app's classes; null draws none. */
export type SemanticStyle = { theme?: Theme; language: string | null } | null;
export type Look = { class: string; style?: string };

const MAX_TOKENS = 20_000;

/** `theme` follows the chosen theme's `semanticHighlighting`; the app's own colours take tokens. */
export function semanticStyle(mode: SemanticMode, theme: Theme | undefined, language: string | null): SemanticStyle {
  if (mode === "off" || (mode === "theme" && theme && !theme.semanticHighlighting)) return null;
  return { theme, language };
}

const count = (value: unknown): value is number => Number.isInteger(value) && (value as number) >= 0;

/** The daemon's answer, and only the tokens that have the right shape. */
export function readTokens(result: unknown): Token[] {
  const tokens = (result as { tokens?: unknown } | null)?.tokens;
  if (!Array.isArray(tokens)) return [];
  return tokens.slice(0, MAX_TOKENS).filter((token: Partial<Token> | null): token is Token =>
    !!token && count(token.line) && count(token.column) && count(token.length) && typeof token.kind === "string" && Array.isArray(token.modifiers));
}

/** The tokens' offsets in the text the server saw, moved past what was typed since. */
export function tokenRanges(sent: Text, since: ChangeDesc, tokens: readonly Token[]): TokenRange[] {
  return tokens.flatMap(({ line, column, length, kind, modifiers }) => {
    if (line >= sent.lines) return [];
    const at = sent.line(line + 1);
    const start = Math.min(at.from + column, at.to);
    const end = Math.min(start + length, at.to);
    const from = since.mapPos(start, 1);
    const to = since.mapPos(end, -1);
    return from < to ? [{ from, to, kind, modifiers }] : [];
  });
}

/** How well `type.modifier:language` fits a token: -1 when it does not. */
export function selectorScore(selector: string, kind: string, modifiers: readonly string[], language: string | null): number {
  const [rest, wanted] = selector.split(":");
  const [type, ...needed] = rest.split(".");
  if (wanted !== undefined && wanted !== language) return -1;
  if ((type !== "*" && type !== kind) || !needed.every((modifier) => modifiers.includes(modifier))) return -1;
  return (wanted === undefined ? 0 : 10) + (type === "*" ? 0 : 100) + 100 * needed.length;
}

/** The colour of the best fitting rule; the later one on a tie. */
function best(rules: readonly (readonly [string, string])[], kind: string, modifiers: readonly string[], language: string | null): string | undefined {
  let score = -1;
  let colour: string | undefined;
  for (const [selector, value] of rules) {
    const fits = selectorScore(selector, kind, modifiers, language);
    if (fits >= 0 && fits >= score) [score, colour] = [fits, value];
  }
  return colour;
}

/** The kinds the app's own colours cover (viewer.css), and the class each takes. */
const CLASSES: Record<string, string> = {
  parameter: "parameter",
  namespace: "type", type: "type", class: "type", enum: "type", interface: "type", struct: "type", typeParameter: "type",
  keyword: "keyword", modifier: "keyword",
  string: "string", number: "string", regexp: "string",
  comment: "comment",
};

/** What a token looks like: null leaves the grammar's colours. */
export function lookOf(style: SemanticStyle, kind: string, modifiers: readonly string[]): Look | null {
  if (!style) return null;
  const { theme, language } = style;
  if (!theme) return Object.hasOwn(CLASSES, kind) ? { class: `sem sem-${CLASSES[kind]}` } : null;
  const own = (theme.semantic ?? []).map((rule) => [rule.selector, rule.colour] as const);
  const colour = hexColour(best(own, kind, modifiers, language) ?? best(Object.entries(theme.fallback ?? {}), kind, modifiers, language));
  return colour ? { class: "sem sem-rule", style: `--syntax-token: ${colour}` } : null;
}

class Held extends RangeValue {
  readonly kind: string;
  readonly modifiers: string[];
  constructor(kind: string, modifiers: string[]) {
    super();
    this.kind = kind;
    this.modifiers = modifiers;
  }
}

export const setTokens = StateEffect.define<readonly TokenRange[]>();
export const semanticStyleOf = Facet.define<SemanticStyle, SemanticStyle>({ combine: (values) => values[0] ?? null });

const held = StateField.define<RangeSet<Held>>({
  create: () => RangeSet.empty,
  update(set, transaction) {
    let next = set.map(transaction.changes);
    for (const effect of transaction.effects) {
      if (!effect.is(setTokens)) continue;
      const builder = new RangeSetBuilder<Held>();
      let end = 0;
      // Overlapping or unordered tokens from a server are skipped, not trusted.
      for (const { from, to, kind, modifiers } of [...effect.value].sort((a, b) => a.from - b.from)) {
        if (from < end || to > transaction.state.doc.length) continue;
        builder.add(from, to, new Held(kind, modifiers));
        end = to;
      }
      next = builder.finish();
    }
    return next;
  },
});

/** The tokens' marks; `semanticStyleOf` says how they look. */
export function semanticTokens(): Extension {
  return [
    held,
    EditorView.decorations.compute([held, semanticStyleOf], (state) => {
      const style = state.facet(semanticStyleOf);
      const builder = new RangeSetBuilder<Decoration>();
      for (const at = state.field(held).iter(); at.value; at.next()) {
        const look = lookOf(style, at.value.kind, at.value.modifiers);
        if (look) builder.add(at.from, at.to, Decoration.mark({ class: look.class, attributes: look.style ? { style: look.style } : undefined }));
      }
      return builder.finish();
    }),
  ];
}
