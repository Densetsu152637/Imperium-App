// The session output levels on the phone: Normal at first, the same four in Settings, and the line a
// screen reader reads as a button with its count and state.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { createViewStore } from "../src/state/transcriptView.ts";
import { Transcript } from "../src/views/SessionView.tsx";
import { Settings } from "../src/views/Settings.tsx";

function memory() {
  const values = new Map<string, string>();
  return { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => void values.set(key, value) };
}

const twelve = Array.from({ length: 12 }, (_, i) => [
  { kind: "thinking", text: "hm", durationMs: 500, ended: true, startedAt: null, lastAt: null },
  { kind: "tool", callId: `c${i}`, tool: "run_command", summary: `step ${i}`, arguments: "", ok: i !== 2, output: "", durationMs: 100 },
]).flat();

const draw = (level: string) => renderToStaticMarkup(createElement(Transcript, { entries: twelve as never, level: level as never, running: false, drive: null }));

test("a session opens in Normal, and the choice is kept on the phone", () => {
  const storage = memory();
  const store = createViewStore(() => storage);
  assert.equal(store.get(), "normal");
  store.set("summary");
  assert.equal(createViewStore(() => storage).get(), "summary");
  assert.equal(createViewStore(() => null).get(), "normal");
});

test("Settings offers the same four levels, with Normal chosen", () => {
  const html = renderToStaticMarkup(createElement(Settings, { computers: [], onPair: async () => undefined, onUnpair: async () => undefined }));
  assert.match(html, /<legend>Session output<\/legend>/);
  assert.equal(html.match(/type="radio" name="session-output"/g)?.length, 4);
  for (const label of ["Summary", "Normal", "Thinking", "Verbose"]) assert.ok(html.includes(label), label);
  assert.match(html, /checked=""\/><span>Normal/);
});

test("twelve commands are one line, read as a button with its count and state", () => {
  const html = draw("normal");
  assert.equal(html.match(/class="tool tool-group"/g)?.length, 1);
  assert.equal(html.match(/<button/g)?.length, 1);
  // Its role is button, its name holds the count and the failures, and it says that it is closed.
  assert.match(html, /<button type="button" class="tool-line" aria-expanded="false">/);
  assert.match(html, /Ran 12 commands<\/span><span class="tool-failure">1 failed<\/span><\/button>/);
  assert.doesNotMatch(html, /Thought for/);
});

test("at Verbose each call's input and output are open, cut at the limit, a program's calls too", () => {
  const call = (callId: string, tool: string, input: string, output: string, extra: object = {}) =>
    ({ kind: "tool", callId, tool, summary: callId, arguments: JSON.stringify({ input }), ok: true, output, durationMs: 100, ...extra });
  const entries = [
    call("c0", "run_command", "first-input", Array.from({ length: 40 }, (_, i) => `row-${i + 1}-end`).join("\n")),
    call("p", "run_script", "program-input", "program-output"),
    call("p:0", "read_file", "inner-input", "inner-output", { parentCallId: "p", ok: false }),
  ];
  const html = renderToStaticMarkup(createElement(Transcript, { entries: entries as never, level: "verbose", running: false, drive: null }));
  assert.equal(html.match(/<details class="tool(?: failed)?" open="">/g)?.length, 3);
  for (const text of ["first-input", "row-16-end", "program-input", "program-output", "inner-input", "inner-output"]) assert.ok(html.includes(text), text);
  assert.ok(!html.includes("row-17-end"));
  assert.match(html, /Show more/);
});

test("the line is a finger's height and one row", () => {
  const css = readFileSync(new URL("../src/styles/components.css", import.meta.url), "utf8");
  const rule = /\n\.tool > \.tool-line \{\n([^}]*)\}/.exec(css.replaceAll("\r\n", "\n"))?.[1] ?? "";
  assert.match(rule, /min-height: var\(--touch-min\);/);
  assert.match(rule, /white-space: nowrap;/);
  const tokens = readFileSync(new URL("../../../packages/ui/src/styles/tokens/base.css", import.meta.url), "utf8");
  assert.match(tokens, /--touch-min: calc\(44 \* var\(--px\)\);/);
});
