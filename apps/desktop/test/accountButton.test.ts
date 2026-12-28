// What the title bar's account button shows (src/models/cloudAccount.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import { accountButton } from "../src/models/cloudAccount.ts";

const signedIn = { signed_in: true, account: { email: "pat@example.com" } };

test("signed out the button offers an account, off while the cloud is not open", () => {
  const open = accountButton({ signed_in: false, account: null }, undefined);
  assert.deepEqual(open.entries.map((entry) => [entry.label, !!entry.disabled]), [["Create account", false], ["Sign in", false]]);
  const closed = accountButton({ signed_in: false, available: false, account: null }, undefined);
  assert.deepEqual(closed.entries.map((entry) => !!entry.disabled), [true, true]);
});

test("signed in it shows the initial, the balance and the account's pages", () => {
  const model = accountButton(signedIn, { micro: 12_000_000, text: "A$12.00" });
  assert.equal(model.text, "P · A$12.00");
  assert.deepEqual(model.entries.map((entry) => entry.label), ["Account", "Devices", "Top up", "Sign out"]);
});

test("a low balance is marked in words, in what is seen and what is read", () => {
  const model = accountButton(signedIn, { micro: 1_000_000, text: "A$1.00" }, { belowMicro: 5_000_000, notified: false });
  assert.match(model.text, /Low balance/);
  assert.match(model.label, /low balance/);
  assert.match(accountButton(signedIn, { micro: 0, text: "A$0.00" }).text, /Low balance/);
  assert.doesNotMatch(accountButton(signedIn, { micro: 1, text: "A$0.01" }).text, /Low/);
});
