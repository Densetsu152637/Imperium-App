// A session's mode in the app (src/sessions/sessionMode.ts). Run with `pnpm test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { modeLockedHint, modeToSend, sessionModeOf } from "../src/sessions/sessionMode.ts";

test("the reported mode wins over the harness", () => {
  assert.equal(sessionModeOf({ mode: "code", harness: { name: "native" } }), "code");
  assert.equal(sessionModeOf({ mode: "chat", harness: { name: "std:default" } }), "chat");
});

test("an older daemon's mode follows from its harness: native is chat", () => {
  assert.equal(sessionModeOf({ harness: { name: "native" } }), "chat");
  assert.equal(sessionModeOf({ harness: { name: "user:consul" } }), "code");
  assert.equal(sessionModeOf({}), "chat");
});

test("a mode is sent only when it changes", () => {
  assert.equal(modeToSend("chat", "code"), "code");
  assert.equal(modeToSend("code", "code"), null);
});

test("the control says why it cannot change now", () => {
  assert.equal(modeLockedHint(false, false), null);
  assert.equal(modeLockedHint(true, false), "The mode can change when the turn ends");
  assert.equal(modeLockedHint(false, true), "Resume the session to change its mode");
  assert.equal(modeLockedHint(true, true), "Resume the session to change its mode");
  assert.equal(modeLockedHint(false, false, true), "A server does not let a connection change a session's mode");
});
