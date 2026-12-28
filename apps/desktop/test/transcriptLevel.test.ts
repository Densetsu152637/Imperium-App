// The level chosen per session (src/sessions/transcriptLevel.ts) and its Settings row. Run with
// `pnpm test` (node's test runner).

import assert from "node:assert/strict";
import { test } from "node:test";

import { KEPT_SESSIONS, createSessionViews } from "../src/sessions/transcriptLevel.ts";
import { CHAT_FIELDS } from "../src/settings/fields/chat.ts";

function memory(initial?: string) {
  const values = new Map<string, string>(initial === undefined ? [] : [["imperium.sessionViews", initial]]);
  return { getItem: (key: string) => values.get(key) ?? null, setItem: (key: string, value: string) => void values.set(key, value) };
}

test("a session follows Settings until one is chosen, and the choice is kept and told", () => {
  const storage = memory();
  const views = createSessionViews(() => storage);
  let told = 0;
  views.subscribe(() => told++);
  assert.equal(views.get("a"), null);
  views.set("a", "verbose");
  assert.equal(views.get("a"), "verbose");
  assert.equal(createSessionViews(() => storage).get("a"), "verbose");
  views.set("a", null);
  assert.equal(createSessionViews(() => storage).get("a"), null);
  assert.equal(told, 2);
});

test("only the last 200 sessions' choices are kept", () => {
  const storage = memory();
  const views = createSessionViews(() => storage);
  for (let i = 0; i <= KEPT_SESSIONS; i++) views.set(`s${i}`, "summary");
  assert.equal(KEPT_SESSIONS, 200);
  assert.equal(views.get("s0"), null);
  assert.equal(views.get("s1"), "summary");
});

test("unreadable or unknown saved choices follow Settings", () => {
  assert.equal(createSessionViews(() => memory("{")).get("a"), null);
  assert.equal(createSessionViews(() => memory('[["a","loud"]]')).get("a"), null);
  assert.equal(createSessionViews(() => null).get("a"), null);
});

test("Settings, General, Chat offers the four levels as Session output, each with its line", () => {
  const field = CHAT_FIELDS.find((each) => each.key === "transcriptView");
  assert.ok(field && field.section === "chat" && field.control.type === "select");
  assert.equal(field.label, "Session output");
  assert.deepEqual(field.control.options.map((option) => option.label), ["Summary", "Normal", "Thinking", "Verbose"]);
  for (const label of ["Summary", "Normal", "Thinking", "Verbose"]) assert.match(field.description, new RegExp(`${label}: .+\\.`));
});
