import assert from "node:assert/strict";
import { test } from "node:test";

import { ChangeSet, Text } from "@codemirror/state";

import { inert, type Safe } from "../src/editor/lang/markdown.ts";
import { placeIn } from "../src/editor/lang/places.ts";
import { completionItems, debounceMs, editIn, langSettings, languageOf, mapDiagnostics, snippetTemplate } from "../src/editor/lang/server.ts";

test("the debounce delay grows with the file", () => {
  assert.deepEqual([100, 10_000, 100_000].map(debounceMs), [150, 500, 800]);
});

test("a change set maps a diagnostic past an insertion", () => {
  const sent = Text.of(["let a = b;"]);
  const since = ChangeSet.of({ from: 0, insert: "// x\n" }, sent.length);
  const found = [{ line: 0, column: 8, end_line: 0, end_column: 9, severity: "error" as const, message: "no b" }];
  const [one] = mapDiagnostics(sent, since, found, false);
  assert.deepEqual([one.from, one.to], [13, 14]);
});

test("snippet text becomes fields and HTML stays text", () => {
  assert.equal(snippetTemplate("f($1, ${2:name})$0"), "f(${1}, ${2:name})${999}");
  assert.equal(snippetTemplate("<img src=x onerror=a()>"), "<img src=x onerror=a()>");
  assert.equal(snippetTemplate("\\$1 ${VAR}"), "$1 $\\{VAR}");
});

test("a hostile hover renders inert", () => {
  const tree = inert('<img src=x onerror="alert(1)">\n\n[go](javascript:alert(1)) ![p](https://x.test/a.png)');
  const tags: string[] = [];
  const walk = (node: Safe) => {
    if (typeof node === "string") return;
    assert.deepEqual(Object.keys(node), ["tag", "children"]);
    tags.push(node.tag);
    node.children.forEach(walk);
  };
  tree.forEach(walk);
  assert.ok(!tags.some((tag) => ["a", "img", "script"].includes(tag)));
});

test("edits outside the buffer are dropped", () => {
  const doc = Text.of(["ab"]);
  const range = (line: number) => ({ start: { line, character: 0 }, end: { line, character: 1 } });
  assert.deepEqual(editIn(doc, { range: range(0), newText: "z" }), { from: 0, to: 1, insert: "z" });
  assert.equal(editIn(doc, { range: range(4), newText: "z" }), null);
});

test("completion answers are read as items, snippets marked", () => {
  const [item] = completionItems({ items: [{ label: "len", insertText: "len($0)", insertTextFormat: 2 }, { nope: 1 }] });
  assert.deepEqual([item.label, item.insert, item.snippet], ["len", "len($0)", true]);
});

test("every file a built-in server takes has its language's settings", () => {
  const files = { rust: ["a.rs"], python: ["a.py", "a.pyi"], typescript: ["a.ts", "a.tsx", "a.js", "a.jsx", "a.mjs", "a.cjs"], go: ["a.go"], cpp: ["a.c", "a.h", "a.cc", "a.cpp", "a.hpp"] };
  for (const [language, names] of Object.entries(files)) for (const name of names) assert.equal(languageOf(name), language, name);
});

test("servers stay off unless enabled, and lint_on is the user's choice alone", () => {
  const entry = (key: string, value: unknown, source = "user") => ({ key, value, source });
  assert.equal(langSettings([], "a.rs").enabled, false);
  assert.equal(langSettings([entry("editor.lang.enabled", false)], "a.rs").enabled, false);
  assert.equal(langSettings([entry("editor.lang.rust.lint_on", "save")], "a.rs").lintOn, "save");
  assert.equal(langSettings([entry("editor.lang.rust.lint_on", "save", "project")], "a.rs").lintOn, "type");
});

test("a path outside the session's folders has no place", () => {
  const roots = [{ index: 0, path: "C:\\work\\app" }];
  assert.deepEqual(placeIn(roots, "c:/work/app/src/A.rs"), { root: 0, path: "src/A.rs" });
  assert.equal(placeIn(roots, "C:\\work\\other\\a.rs"), null);
  assert.equal(placeIn(roots, "C:\\work\\app\\..\\other"), null);
});
