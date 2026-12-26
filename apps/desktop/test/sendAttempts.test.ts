import assert from "node:assert/strict";
import { test } from "node:test";

import type { DaemonClient } from "@imperium/client";
import type { SessionSendParams } from "@imperium/protocol";

import { BUDGET_EXCEEDED } from "../src/models/budgets.ts";
import { createBudgetDecisions, deliverBudgetedSend, onOriginConnection } from "../src/app/sessions/sendAttempts.ts";

const askError = (message: string) => ({
  code: BUDGET_EXCEEDED,
  data: { budget_id: "test-budget", action: "ask", message },
});
const attachment = {
  id: "a1", name: "notes.txt", kind: "file" as const, mime: "text/plain", size: 5,
  path: "/attachments/notes.txt", copied: true, vision: false,
};
const first: SessionSendParams = { session_id: "s1", text: "First", mode: "steer", typed: true, attachments: [attachment] };
const second: SessionSendParams = { session_id: "s1", text: "Second", mode: "queue", typed: true };
const third: SessionSendParams = { session_id: "s2", text: "Third", mode: "queue", typed: true };
const source = {} as DaemonClient;

test("outstanding budget decisions keep their original payload, failure result, and session", async () => {
  const decisions = createBudgetDecisions();
  const calls: SessionSendParams[] = [];
  const errors: unknown[] = [];
  const refusal = new Error("Retry refused");
  let clearCount = 0;
  const send = (params: SessionSendParams) => deliverBudgetedSend(params, {
    async call(request) {
      calls.push(request);
      if (!request.confirm_budget) throw askError(`Limit for ${request.text}`);
      if (params === first) throw refusal;
    },
    ask: (message) => decisions.ask({ text: params.text, sessionId: params.session_id, message }, source),
    showPending: () => () => { clearCount += 1; },
    report: (error) => errors.push(error),
  });

  const deliveredFirst = send(first);
  const deliveredSecond = send(second);
  const deliveredThird = send(third);
  await Promise.resolve();
  const [askFirst, askSecond, askThird] = decisions.read();
  assert.deepEqual(decisions.read().map(({ sessionId, text, message }) => [sessionId, text, message]), [
    ["s1", "First", "Limit for First"],
    ["s1", "Second", "Limit for Second"],
    ["s2", "Third", "Limit for Third"],
  ]);
  assert.deepEqual(calls, [first, second, third]);

  askSecond.answer(true);
  askSecond.answer(true);
  assert.equal(await deliveredSecond, true);
  askFirst.answer(true);
  assert.equal(await deliveredFirst, false);
  askThird.answer(false);
  assert.equal(await deliveredThird, false);
  assert.deepEqual(calls, [first, second, third, { ...second, confirm_budget: true }, { ...first, confirm_budget: true }]);
  assert.deepEqual(errors, [refusal]);
  assert.equal(clearCount, 4);
  assert.deepEqual(decisions.read(), []);
});

test("a second budget refusal settles the confirmed attempt without prompting or sending again", async () => {
  const calls: SessionSendParams[] = [];
  const reported: unknown[] = [];
  let asks = 0;
  const refusal = askError("Still over budget");
  const delivered = await deliverBudgetedSend(first, {
    async call(request) {
      calls.push(request);
      throw refusal;
    },
    async ask() {
      asks += 1;
      return true;
    },
    showPending: () => () => undefined,
    report: (error) => reported.push(error),
  });
  assert.equal(delivered, false);
  assert.equal(asks, 1);
  assert.deepEqual(calls, [first, { ...first, confirm_budget: true }]);
  assert.deepEqual(reported, [refusal]);
});

test("a stale budget callback cannot confirm through the replacement privileged route", async () => {
  const replacement = {} as DaemonClient;
  const decisions = createBudgetDecisions();
  const privilegedCalls: { connection: DaemonClient; request: SessionSendParams }[] = [];
  const reported: unknown[] = [];
  let live = source;
  const privilegedCall = async (request: SessionSendParams) => {
    privilegedCalls.push({ connection: live, request });
    if (!request.confirm_budget) throw askError("Budget used up");
  };
  const result = deliverBudgetedSend(first, {
    call: (request) => request.confirm_budget
      ? onOriginConnection(source, () => live, () => privilegedCall(request))
      : privilegedCall(request),
    ask: (message) => decisions.ask({ text: first.text, sessionId: first.session_id, message }, source),
    showPending: () => () => undefined,
    report: (error) => reported.push(error),
  });

  await Promise.resolve();
  const [stale] = decisions.read();
  live = replacement;
  stale.answer(true);
  assert.equal(await result, false);
  assert.deepEqual(privilegedCalls, [{ connection: source, request: first }]);
  assert.match(String(reported[0]), /connection changed before confirmation/);
  assert.deepEqual(decisions.read(), []);
});
