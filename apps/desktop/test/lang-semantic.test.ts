import assert from "node:assert/strict";
import { test } from "node:test";

import { ChangeSet, EditorState, Text } from "@codemirror/state";
import { EditorView } from "@codemirror/view";

import { lookOf, readTokens, semanticStyle, semanticStyleOf, semanticTokens, setTokens, tokenRanges } from "../src/editor/lang/semantic.ts";
import { importTheme, readThemes } from "../src/editor/themes/importer.ts";

// What a fake server's tokens look like once the daemon has named them.
const answer = { tokens: [{ line: 0, column: 5, length: 1, kind: "parameter", modifiers: [] }] };

const marks = (state: EditorState) =>
  state.facet(EditorView.decorations).flatMap((source) => {
    const found: string[] = [];
    if (typeof source !== "function") for (const at = source.iter(); at.value; at.next()) found.push(`${at.from}-${at.to} ${at.value.spec.class}`);
    return found;
  });

test("a parameter is marked with the app's parameter colour, and off draws nothing", () => {
  const doc = Text.of(["fn f(a: u8) {}"]);
  const ranges = tokenRanges(doc, ChangeSet.empty(doc.length), readTokens(answer));
  for (const [mode, expected] of [["theme", ["5-6 sem sem-parameter"]], ["off", []]] as const) {
    const state = EditorState.create({ doc, extensions: [semanticTokens(), semanticStyleOf.of(semanticStyle(mode, undefined, "rust"))] });
    assert.deepEqual(marks(state.update({ effects: setTokens.of(ranges) }).state), expected);
  }
});

test("hostile or stale tokens are dropped", () => {
  assert.deepEqual(readTokens({ tokens: [null, { line: -1, column: 0, length: 1, kind: "type", modifiers: [] }] }), []);
  const doc = Text.of(["ab"]);
  assert.deepEqual(tokenRanges(doc, ChangeSet.empty(2), [{ line: 4, column: 0, length: 1, kind: "type", modifiers: [] }]), []);
  assert.equal(lookOf({ language: null }, "constructor", []), null);
});

test("semanticTokenColors rules by modifier and language, then the fallback table", () => {
  const { theme } = importTheme(
    JSON.stringify({
      semanticHighlighting: true,
      colors: { "editor.background": "#000000" },
      tokenColors: [{ scope: "variable.other.constant", settings: { foreground: "#111111" } }],
      semanticTokenColors: { "*.deprecated": "#222222", "*.readonly:rust": { foreground: "#333333" }, "function": "url(x)" },
    }),
    "t.json",
  );
  assert.ok(theme);
  const [stored] = readThemes({ themes: [theme] });
  const colour = (language: string, kind: string, modifiers: string[]) => lookOf(semanticStyle("theme", stored, language), kind, modifiers)?.style;
  assert.equal(colour("rust", "function", ["deprecated"]), "--syntax-token: #222222");
  assert.equal(colour("rust", "variable", ["readonly"]), "--syntax-token: #333333");
  assert.equal(colour("go", "variable", ["readonly"]), "--syntax-token: #111111");
  assert.equal(colour("go", "function", []), undefined);
  assert.equal(semanticStyle("theme", { ...stored, semanticHighlighting: false }, "rust"), null);
});
