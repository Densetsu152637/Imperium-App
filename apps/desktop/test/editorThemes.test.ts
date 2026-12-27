import assert from "node:assert/strict";
import { test } from "node:test";

import { ratio } from "../src/editor/themes/contrast.ts";
import { adjustForContrast, hexColour, importTheme, readThemes, resolveScope, THEME_MAX_BYTES } from "../src/editor/themes/importer.ts";

test("the longer scope wins, and the later rule on a tie", () => {
  const rules = [
    { scope: "entity.name.function", colour: "#111111" },
    { scope: "entity.name.function.member", colour: "#222222" },
    { scope: "entity.name.function.member", colour: "#333333" },
  ];
  assert.equal(resolveScope(rules, "entity.name.function.member")?.colour, "#333333");
});

test("comments and trailing commas are read; hostile values are dropped and reported", () => {
  const text = `{ // a theme
    "include": "./other.json",
    "colors": { "editor.background": "#000000", "editor.foreground": "red; background:url(x)", },
    "tokenColors": [
      { "scope": "keyword", "settings": { "foreground": "#ff000080", "fontStyle": "italic; color: red" } },
      { "scope": "source string", "settings": { "foreground": "#123456" } },
    ],
  }`;
  const { theme, report } = importTheme(text, "t.json");
  assert.deepEqual(theme?.colours, { "--code-bg": "#000000", "--syntax-keyword": "#800000" });
  assert.ok(report.length >= 4);
  for (const bad of ["var(--x)", "#12345"]) assert.equal(hexColour(bad), null);
  assert.equal(importTheme(" ".repeat(THEME_MAX_BYTES + 1), "t").theme, null);
});

test("adjusting changes only the failing colours", () => {
  const theme = { id: "t", name: "t", colours: { "--code-bg": "#000000", "--text": "#ffffff", "--syntax-comment": "#222222" } };
  const next = adjustForContrast(theme);
  assert.equal(next.colours["--text"], "#ffffff");
  assert.ok(ratio(next.colours["--syntax-comment"] ?? "#000000", "#000000") >= 4.5);
});

test("a stored theme is validated again", () => {
  const [theme] = readThemes({ themes: [{ id: "a", name: "a", colours: { "--text": "url(x)", "--code-bg": "#010203", color: "#ffffff" } }] });
  assert.deepEqual(theme.colours, { "--code-bg": "#010203" });
});
