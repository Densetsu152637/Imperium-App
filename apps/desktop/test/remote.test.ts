import assert from "node:assert/strict";
import { test } from "node:test";

import { awayState } from "../src/settings/phoneLink.ts";
import { REMOTE_DISCLOSURE, remoteIndicator } from "../src/settings/remote.ts";

test("the indicator shows the account and computer while on, and never a stale email", () => {
  assert.equal(remoteIndicator(null), null);
  assert.equal(remoteIndicator({ on: false, account_email: "a@example.com" }), null);
  assert.equal(remoteIndicator({ on: true, account_email: "a@example.com", fingerprint: "ab" }), "Remote on: a@example.com (ab)");
  assert.equal(remoteIndicator({ on: true }), "Remote on: unknown account (unknown computer)");
});

test("the disclosure names the metadata and the residual risk", () => {
  assert.match(REMOTE_DISCLOSURE, /metadata linked to your account/);
  assert.match(REMOTE_DISCLOSURE, /evade the gates/);
});

test("without a relay address Imperium Cloud is not open: the switch and pairing are off with that reason", () => {
  const state = awayState({ on: false }, false);
  assert.equal(state.open, false);
  assert.equal(state.switchOff, true);
  assert.match(state.why ?? "", /Imperium Cloud is not open yet/);
  assert.match(state.pairingBlocked ?? "", /Imperium Cloud is not open yet/);
});

test("a phone can pair over the user's own network whatever Imperium Cloud says", { skip: process.env.IMPERIUM_PHONE_TESTS !== "true" }, () => {
  for (const status of [{ on: false }, { on: false, relay: "r.example" }, { on: false, relay: "r.example", account_email: "a@example.com" }]) {
    assert.equal(awayState(status, true).pairingBlocked, null);
  }
});

test("pairing needs away from home on and an account when there is no listener", { skip: process.env.IMPERIUM_PHONE_TESTS !== "true" }, () => {
  const relay = "r.example";
  const account_email = "a@example.com";
  assert.match(awayState({ on: false, relay }, false).pairingBlocked ?? "", /Sign in/);
  assert.match(awayState({ on: false, relay, account_email }, false).pairingBlocked ?? "", /Turn on/);
  assert.equal(awayState({ on: false, relay, account_email }, false).switchOff, false);
  assert.equal(awayState({ on: true, relay, account_email }, false).pairingBlocked, null);
  // Left on by a signed-out account: it can still be turned off, and pairs no phone.
  const signedOut = awayState({ on: true, relay }, false);
  assert.equal(signedOut.switchOff, false);
  assert.match(signedOut.pairingBlocked ?? "", /Sign in/);
});
