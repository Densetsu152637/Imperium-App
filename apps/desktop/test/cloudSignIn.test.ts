import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import { DISCLOSURE, pollEnd, pollSignIn, signInLink, signInStep, startSignIn, stepTitle, timeLeft } from "../src/models/cloudSignIn.ts";

const recorder = () => {
  const calls: [string, unknown][] = [];
  return { calls, caller: { call: <R>(method: string, params?: unknown) => (calls.push([method, params]), Promise.resolve({} as R)) } };
};

test("the desktop shows the CLI's disclosure word for word", () => {
  const source = readFileSync(new URL("../../../crates/imperium-cli/src/cloud.rs", import.meta.url), "utf8");
  const text = /const DISCLOSURE: &str = "\\\r?\n([\s\S]*?)";/.exec(source)?.[1] ?? "";
  const flat = text.replace(/\r?\n {2}/g, " ").split(/\r?\n/).filter((line) => line.startsWith("- ")).map((line) => line.slice(2));
  assert.deepEqual(DISCLOSURE, flat);
});

test("a sign-in sends the accepted disclosure and answers only when asked to", async () => {
  const { calls, caller } = recorder();
  await startSignIn(caller);
  await pollSignIn(caller, "s");
  await pollSignIn(caller, "s", false);
  assert.deepEqual(calls, [
    ["cloud.sign_in_start", { flow: "loopback", accepted_disclosure: true }],
    ["cloud.sign_in_poll", { sign_in_id: "s" }],
    ["cloud.sign_in_poll", { sign_in_id: "s", confirm: false }],
  ]);
});

test("a code is asked for with the same accepted disclosure", async () => {
  const { calls, caller } = recorder();
  await startSignIn(caller, "device");
  assert.deepEqual(calls, [["cloud.sign_in_start", { flow: "device", accepted_disclosure: true }]]);
});

test("each end of a sign-in has its step and its words", () => {
  const started = { sign_in_id: "s", flow: "loopback", authorization_url: "https://x/a", browser_opened: true, user_code: null, verification_uri: null, verification_uri_complete: null, expires_in_s: 300 } as const;
  const account = { email: "pat@example.com", provider: "google" };
  assert.equal(signInStep(null, null, null), "terms");
  assert.equal(signInStep(started, null, null), "browser");
  assert.equal(signInStep(started, { state: "awaiting_confirmation", account, message: null }, null), "confirm");
  assert.equal(signInStep(started, null, "refused"), "ended");
  assert.equal(pollEnd({ state: "pending", account: null, message: null }), null);
  assert.equal(pollEnd({ state: "declined", account: null, message: null }), "Nothing was stored on this computer.");
  assert.equal(pollEnd({ state: "failed", account: null, message: "the code expired" }), "the code expired");
  assert.equal(stepTitle("confirm", { state: "awaiting_confirmation", account, message: null }), "Signed in as pat@example.com with google");
  assert.equal(signInLink(started), "https://x/a");
  assert.equal(timeLeft(65), "1:05 left");
  assert.equal(timeLeft(0), "No time left");
});
