import assert from "node:assert/strict";
import { test } from "node:test";

import { MAX_TABS, readEditorDoc, withoutTab, withTab, type Tab } from "../src/editor/tabs.ts";

const tab = (n: number): Tab => ({ root: 0, path: `f${n}` });
const full = Array.from({ length: MAX_TABS }, (_, n) => tab(n));

test("over the cap the oldest clean tab closes, and none when all are dirty", () => {
  const next = withTab(full, tab(99), (open) => open.path === "f0");
  assert.equal(next?.length, MAX_TABS);
  assert.ok(next?.some((open) => open.path === "f0"));
  assert.ok(!next?.some((open) => open.path === "f1"));
  assert.equal(withTab(full, tab(99), () => true), null);
});

test("closing shows the neighbour", () => {
  assert.equal(withoutTab([tab(1), tab(2), tab(3)], tab(2)).next?.path, "f3");
  assert.equal(withoutTab([tab(1), tab(2)], tab(2)).next?.path, "f1");
});

test("a stored document restores its tabs without content, and a damaged one gives none", () => {
  const stored = { version: 1, sessions: { s: [{ root: 0, path: "a", line: 3, text: "secret" }, { root: -1, path: "b" }] } };
  assert.deepEqual(readEditorDoc(stored).sessions.s, [{ root: 0, path: "a", line: 3 }]);
  for (const damaged of [undefined, "x", { version: 2 }, { version: 1, sessions: 4 }]) assert.deepEqual(readEditorDoc(damaged).sessions, {});
});
