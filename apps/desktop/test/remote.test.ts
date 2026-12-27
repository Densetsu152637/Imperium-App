import assert from "node:assert/strict";
import { test } from "node:test";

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
