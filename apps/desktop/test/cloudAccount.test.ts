// The Imperium Cloud account view and the low-balance alert (src/models/cloudAccount.ts).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { CloudLimits, CloudUsageResult } from "@imperium/protocol";

import { formatUsd } from "../src/models/budgets.ts";
import { ACCOUNT_GIVES, accountValues, ALERT_OFF, isOpen, checkBalance, loadAlert, parseAmount, raisesCap } from "../src/models/cloudAccount.ts";

function view(groups: [string, number][]): CloudUsageResult {
  return {
    currency: "AUD",
    group_by: "account",
    rows: groups.map(([group, charged_micro]) => ({ group, charged_micro, requests: 0, prompt_tokens: 0, completion_tokens: 0, estimated: false })),
    total_charged_micro: 0,
    total_charged_display: "",
  };
}

test("the view's rows are read by name and keep the daemon's text", () => {
  const values = accountValues(view([["balance\tA$12.00", 12_000_000], ["local_daily\tA$2.00", 2_000_000], ["junk", 1]]));
  assert.deepEqual(values.get("balance"), { micro: 12_000_000, text: "A$12.00" });
  assert.equal(values.get("local_daily")?.text, "A$2.00");
  assert.equal(values.size, 2);
});

test("a low balance notifies once until it rises again, and an empty amount turns it off", () => {
  let alert = { belowMicro: 5_000_000 as number | null, notified: false };
  const step = (balance: number) => {
    const checked = checkBalance(alert, balance);
    alert = checked.alert;
    return checked.notify;
  };
  assert.deepEqual([step(4_000_000), step(3_000_000), step(6_000_000), step(4_000_000)], [true, false, false, true]);
  assert.equal(checkBalance(ALERT_OFF, 0).notify, false);
  assert.deepEqual(loadAlert({ getItem: () => null }), ALERT_OFF);
  assert.deepEqual(loadAlert({ getItem: () => "not json" }), ALERT_OFF);
});

test("amounts are parsed, and only a looser cap is a raise", () => {
  assert.equal(parseAmount("2.5"), 2_500_000);
  assert.equal(parseAmount(" "), null);
  assert.equal(parseAmount("-1"), undefined);
  assert.equal(parseAmount("$2"), undefined);
  const caps: CloudLimits = { per_session_micro: null, daily_micro: 10, monthly_micro: null, allow_local_api: false };
  assert.equal(raisesCap(caps, { ...caps, daily_micro: 5 }), false);
  assert.equal(raisesCap(caps, { ...caps, per_session_micro: 5 }), false);
  assert.equal(raisesCap(caps, { ...caps, daily_micro: 11 }), true);
  assert.equal(raisesCap(caps, { ...caps, daily_micro: null }), true);
});

test("locally priced amounts name US dollars", () => {
  for (const amount of [0, 0.001, 3.1]) assert.match(formatUsd(amount), /US\$/);
});

test("an account is offered in three lines, and only a daemon that says not open turns it off", () => {
  assert.equal(ACCOUNT_GIVES.length, 3);
  assert.match(ACCOUNT_GIVES[0], /own model providers while signed out/);
  assert.match(ACCOUNT_GIVES[1], /When available.*hosted models/);
  assert.match(ACCOUNT_GIVES[2], /inference balance and spending caps are separate from hosting/);
  assert.equal(isOpen({ available: false }), false);
  assert.equal(isOpen({ available: true }), true);
  assert.equal(isOpen({}), true);
});
