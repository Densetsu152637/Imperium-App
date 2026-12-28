import assert from "node:assert/strict";
import { test } from "node:test";

import type { SessionState } from "@imperium/client";
import { DASH, headerTotals, loadCollapsed, mainAgent, progress, saveCollapsed, topTools } from "../src/panels/agentSummary.ts";

const session = (over: object) => ({ summary: {}, tasks: {}, calls: [], turnCallsFrom: 0, breakdowns: {}, ...over }) as unknown as SessionState;

test("unknown values are a dash, never zero", () => {
  const empty = session({});
  assert.deepEqual(mainAgent(empty), { effort: DASH, context: DASH, cost: DASH, time: DASH });
  const sum = headerTotals(empty, 0);
  assert.deepEqual([sum.cost, sum.tokens, sum.elapsed], [DASH, DASH, DASH]);
  assert.equal(progress({ plan: null, contextFill: null }), DASH);
  assert.equal(topTools(undefined), DASH);
});

test("totals count subagents by status and span their work", () => {
  const task = (status: string, startedAt: number, endedAt: number | null) => ({ status, startedAt, endedAt });
  const sum = headerTotals(session({ tasks: { a: task("running", 1000, null), b: task("finished", 2000, 3000), c: task("failed", 2000, 3000) } }), 61_000);
  assert.deepEqual([sum.running, sum.done, sum.failed, sum.elapsed], [1, 1, 1, "1m 00s"]);
});

test("a card shows plan steps, else the context fill, and the top three tools", () => {
  const steps = [{ status: "done" }, { status: "pending" }];
  assert.equal(progress({ plan: { steps } as never, contextFill: null }), "1/2 steps");
  assert.equal(progress({ plan: null, contextFill: { promptTokens: 250, contextWindow: 1000 } }), "context 25%");
  assert.equal(topTools({ read: 5, grep: 2, edit: 9, shell: 1 }), "edit ×9, read ×5, grep ×2");
});

test("the collapsed state is remembered", () => {
  const kept = new Map<string, string>();
  const storage = { getItem: (key: string) => kept.get(key) ?? null, setItem: (key: string, value: string) => void kept.set(key, value) };
  assert.equal(loadCollapsed(storage), false);
  saveCollapsed(true, storage);
  assert.equal(loadCollapsed(storage), true);
});
