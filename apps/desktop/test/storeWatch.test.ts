// A view that renders a stored document follows this window's own changes, not only other windows'.

import assert from "node:assert/strict";
import { test } from "node:test";

import { setDoc, subscribeDoc, watchDoc } from "../src/shared/store.ts";

test("watchDoc hears this window's own setDoc; subscribeDoc stays for other windows'", () => {
  Object.assign(globalThis, { window: globalThis });
  let watched = 0;
  let subscribed = 0;
  const stopWatching = watchDoc("editor", () => watched++);
  const stopSubscribed = subscribeDoc("editor", () => subscribed++);
  setDoc("editor", { version: 1, prefs: { autoSave: true }, sessions: {} });
  assert.deepEqual([watched, subscribed], [1, 0]);
  stopWatching();
  setDoc("editor", { version: 1, prefs: { autoSave: false }, sessions: {} });
  assert.equal(watched, 1);
  stopSubscribed();
});
