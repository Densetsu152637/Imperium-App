// A takeover's words in the transcript (src/sessions/sessions.ts): plain text, never markup.
import assert from "node:assert/strict";
import { test } from "node:test";

import type { AgentEvent, SessionEvent, SessionSummary } from "@imperium/protocol";

import { applyEvent, newSession } from "../src/sessions/sessions.ts";

const summary = { id: "s", model: "m", project_dir: "/p" } as unknown as SessionSummary;
const at = (event: SessionEvent): AgentEvent => ({ session_id: "s", agent_id: "t1", event }) as unknown as AgentEvent;

test("a question and a hand-back are notices that keep markdown and links as written", () => {
  const payload = "**bold** [link](javascript:alert(1)) <img src=x> http://example.test";
  // The engine reports both as the subagent's own events, after the root spawned it.
  const spawned = { session_id: "s", agent_id: "root", event: { type: "task_spawned", task_id: "t1", title: "t1", brief: "b", model: "m" } };
  let state = applyEvent(newSession(summary), spawned as unknown as AgentEvent);
  state = applyEvent(state, at({ type: "escalation_question", task_id: "t1", lineage: "ab", question: payload }));
  state = applyEvent(state, at({ type: "escalation_handback", task_id: "t1", lineage: "ab", status: "cancelled" }));
  const text = JSON.stringify(state.tasks.t1.entries);
  assert.ok(text.includes(JSON.stringify(`Consul asks about t1: ${payload}`).slice(1, -1)));
  assert.ok(text.includes("Consul handed t1 back: cancelled"));
  assert.ok(text.includes('"kind":"notice"'));
});

test("a critic's verdict reasons reach the task as the report's own characters, and the verdict adds no entry", () => {
  const reason = "**not done** [fix](javascript:alert(1)) <img src=x onerror=alert(2)> http://example.test";
  const root = (event: unknown) => ({ session_id: "s", agent_id: "root", event }) as unknown as AgentEvent;
  let state = applyEvent(newSession(summary), root({ type: "task_spawned", task_id: "t1", title: "critic of t0", brief: "b", model: "m" }));
  state = applyEvent(state, at({ type: "task_finished", task_id: "t1", ok: true, report: reason, usage: {} } as unknown as SessionEvent));
  assert.equal(state.tasks.t1.report, reason);
  const before = JSON.stringify(state.tasks.t1.entries);
  state = applyEvent(state, at({ type: "critic_verdict", task_id: "t1", critiques: "t0", lineage: "ab", outcome: "rejected" }));
  assert.equal(JSON.stringify(state.tasks.t1.entries), before);
  assert.equal(state.tasks.t1.report, reason);
});
