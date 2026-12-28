// Creating a session with a Ratio profile (src/sessions/createWithProfile.ts, PROFILE-PICK P1 and
// P6): a profile other than native goes on the app's own connection; refused because the
// connection is not the user's own, the session is created on the native loop and the refusal is
// returned to be shown; any other refusal creates nothing and never another profile.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { SessionCreateParams, SessionCreateResult } from "@imperium/protocol";

import { createWithProfile, notLocalRefusal, type Caller } from "../src/sessions/createWithProfile.ts";

const CREATED: SessionCreateResult = { session_id: "s2", model: null, isolation: "none", environment_id: "env", folders: [], worktrees: [], warnings: [] };

/** A connection that records each create and answers with `answer` (a rejection when it returns an Error). */
function connection(answer: (params: SessionCreateParams) => SessionCreateResult | Error = () => CREATED) {
  const sent: SessionCreateParams[] = [];
  const caller: Caller = {
    call: async <Result,>(method: string, params?: unknown): Promise<Result> => {
      assert.equal(method, "session.create");
      sent.push(params as SessionCreateParams);
      const value = answer(params as SessionCreateParams);
      if (value instanceof Error) throw value;
      return value as Result;
    },
  };
  return { caller, sent };
}

/** The daemon's `-32005` as the web client rejects with it (an `RpcError`). */
const forbidden = (message: string) => Object.assign(new Error(message), { code: -32005 });

test("a picked profile is sent as profile on the app's own connection", async () => {
  const webview = connection();
  const own = connection();
  const outcome = await createWithProfile({ webview: webview.caller, own: own.caller }, { environment_id: "env", profile: "emperor" }, false);
  assert.deepEqual(own.sent, [{ environment_id: "env", profile: "emperor" }]);
  assert.deepEqual(webview.sent, []);
  assert.deepEqual(outcome, { ok: true, value: { created: CREATED, viaOwn: true, refused: null } });
});

test("native and no profile stay on the webview's connection", async () => {
  for (const params of [{ environment_id: "env", profile: "native" }, { environment_id: "env" }]) {
    const webview = connection();
    const own = connection();
    const outcome = await createWithProfile({ webview: webview.caller, own: own.caller }, params, false);
    assert.deepEqual(webview.sent, [params]);
    assert.deepEqual(own.sent, []);
    assert.equal(outcome.ok && outcome.value.viaOwn, false);
  }
});

test("outside the desktop app the profile is an ordinary call on the webview's connection", async () => {
  const webview = connection();
  const outcome = await createWithProfile({ webview: webview.caller, own: null }, { environment_id: "env", profile: "emperor" }, false);
  assert.deepEqual(webview.sent, [{ environment_id: "env", profile: "emperor" }]);
  assert.equal(outcome.ok && outcome.value.viaOwn, false);
});

test("refused on a connection that is not the local socket, the session runs native and the refusal is returned", async () => {
  const words = "only a process of your own on the local socket may select a session's harness";
  const webview = connection((params) => (params.profile === "emperor" ? forbidden(words) : CREATED));
  const outcome = await createWithProfile({ webview: webview.caller, own: null }, { environment_id: "env", profile: "emperor" }, false);
  assert.deepEqual(webview.sent, [
    { environment_id: "env", profile: "emperor" },
    { environment_id: "env", profile: "native" },
  ]);
  assert.deepEqual(outcome, { ok: true, value: { created: CREATED, viaOwn: false, refused: words } });
});

const ATTACHED =
  "this window is attached to another imperium-core than the one on this computer's local socket, and the app makes these calls only to its own: nothing was sent.";

test("attached to another computer, the picked profile is sent there on the window's connection", async () => {
  const own = connection(() => new Error(ATTACHED));
  const webview = connection();
  const outcome = await createWithProfile({ webview: webview.caller, own: own.caller }, { environment_id: "env", profile: "consul" }, false);
  assert.deepEqual(webview.sent, [{ environment_id: "env", profile: "consul" }]);
  assert.deepEqual(outcome, { ok: true, value: { created: CREATED, viaOwn: false, refused: null } });
});

test("a profile the other computer has not accepted falls back to native there, naming profile.remote", async () => {
  const words = "permission denied: the profile consul is not accepted from other devices: `profile.remote` on the computer that runs sessions does not list it";
  const own = connection(() => new Error(ATTACHED));
  const webview = connection((params) => (params.profile === "consul" ? forbidden(words) : CREATED));
  const outcome = await createWithProfile({ webview: webview.caller, own: own.caller }, { environment_id: "env", profile: "consul" }, false);
  assert.deepEqual(webview.sent, [
    { environment_id: "env", profile: "consul" },
    { environment_id: "env", profile: "native" },
  ]);
  assert.equal(outcome.ok && outcome.value.refused, words);
  assert.match(String(outcome.ok && outcome.value.refused), /profile\.remote/);
});

test("the refusal shown is the daemon's own words, without the app connection's error prefix", async () => {
  const own = connection(() => new Error("imperium-core returned error -32005: nobody may select a session's harness on a daemon in server mode"));
  const webview = connection();
  const outcome = await createWithProfile({ webview: webview.caller, own: own.caller }, { environment_id: "env", profile: "emperor" }, false);
  assert.equal(outcome.ok && outcome.value.refused, "nobody may select a session's harness on a daemon in server mode");
});

test("any other refusal creates nothing, and no other profile is tried", async () => {
  const own = connection(() => new Error("imperium-core returned error -32602: user:broken does not compile"));
  const webview = connection();
  const outcome = await createWithProfile({ webview: webview.caller, own: own.caller }, { environment_id: "env", profile: "user:broken" }, false);
  assert.equal(own.sent.length, 1);
  assert.deepEqual(webview.sent, []);
  assert.equal(outcome.ok, false);
  assert.match(String(!outcome.ok && (outcome.error as Error).message), /does not compile/);
});

test("in an environment that allows more, the native retry stays on the app's own connection and its refusal is the answer", async () => {
  const own = connection(() => forbidden("nobody may select a session's harness on a daemon in server mode"));
  const webview = connection();
  const outcome = await createWithProfile({ webview: webview.caller, own: own.caller }, { environment_id: "env", profile: "emperor" }, true);
  assert.deepEqual(
    own.sent.map((params) => params.profile),
    ["emperor", "native"],
  );
  assert.deepEqual(webview.sent, []);
  assert.equal(outcome.ok, false);
});

test("the not-local refusal is told apart from other errors", () => {
  assert.equal(notLocalRefusal(forbidden("no")), true);
  assert.equal(notLocalRefusal(new Error("imperium-core returned error -32005: only a process of your own ...")), true);
  assert.equal(notLocalRefusal("this window is attached to another imperium-core than the one on this computer's local socket"), true);
  assert.equal(notLocalRefusal(new Error("imperium-core returned error -32602: unknown harness")), false);
  assert.equal(notLocalRefusal(Object.assign(new Error("x"), { code: -32602 })), false);
  assert.equal(notLocalRefusal(new Error("imperium-core returned error -320050: not it")), false);
});
