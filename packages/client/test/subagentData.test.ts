// A subagent's profile, effort, parent and totals (PANEL/DATA).

import assert from "node:assert/strict";
import { test } from "node:test";

import type { AgentEvent, SessionSummary } from "@imperium/protocol";

import { applyEvent, newSession } from "../src/sessions/sessions.ts";

const summary = { session_id: "s1", project_dir: "/work", folders: ["/work"], model: "fake:m", title: "One", status: "idle" } as unknown as SessionSummary;
const event = (agent_id: string, body: Record<string, unknown>): AgentEvent => ({ agent_id, event: body }) as unknown as AgentEvent;
const usage = { prompt_tokens: 10, completion_tokens: 5, cached_tokens: 0 };

const history = [
  event("root", { type: "task_spawned", task_id: "t1", brief: "b", model: "m", title: "T", profile: "critic", effort: "high", parent_id: "root" }),
  event("t1", { type: "tool_started", call_id: "c1", tool: "grep", summary: "s" }),
  event("t1", { type: "tool_started", call_id: "c1", tool: "grep", summary: "s" }),
  event("t1", { type: "model_call_completed", model: "m", usage }),
  event("t1", { type: "context_breakdown", model: "m", prompt_tokens: 10, context_window: 100, categories: [] }),
  event("root", { type: "task_resumed", task_id: "t1", model: "m", text: "more" }),
  event("t1", { type: "model_call_completed", model: "m", usage }),
];

test("a task keeps its profile, effort, parent and totals across a replay and a resume", () => {
  const state = history.reduce((now, next) => applyEvent(now, next), newSession(summary));
  const task = state.tasks.t1!;
  assert.deepEqual([task.profile, task.effort, task.parent], ["critic", "high", "root"]);
  assert.equal(task.tokens, 30);
  assert.deepEqual(task.contextFill, { promptTokens: 10, contextWindow: 100 });
  assert.deepEqual(task.toolCounts, { grep: 1 });
});

test("an old journal loads with the new fields absent", () => {
  const state = applyEvent(newSession(summary), event("root", { type: "task_spawned", task_id: "t1", brief: "b", model: "m", title: "T" }));
  const task = state.tasks.t1!;
  assert.deepEqual([task.profile, task.effort, task.contextFill], [undefined, undefined, null]);
});
