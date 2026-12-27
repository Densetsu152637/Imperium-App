import assert from "node:assert/strict";
import { test } from "node:test";
import type { WorkflowEventParams } from "@imperium/protocol";
import { agentState, applyWorkflowEvent, applyWorkflowEvents, budgetUsed, cut, dotStatus, missedEvents, TEXT_CHARS, type WorkflowView } from "../src/workflows/workflowRun.ts";

const start: WorkflowView = {
  run: { session_id: "s", workflow: "std:x", status: "running", phases: [], limits: { max_agents: 64, budget_tokens: 2000 }, hosted_strong: false, last_seq: 1 },
  logs: [],
};

const event = (seq: number, body: object) => ({ session_id: "s", version: 1, seq, ...body }) as WorkflowEventParams;

/** A recorded stream: one phase, one agent that waits for a lease, runs and finishes. */
const recorded = [
  event(2, { type: "phase", name: "Plan" }),
  event(3, { type: "agent_queued", agent_id: "a", label: "plan", profile: "scout" }),
  event(4, { type: "agent_queued", agent_id: "a", label: "plan (waiting for lease: trainer)" }),
  event(5, { type: "agent_started", agent_id: "a", model: "local:m" }),
  event(6, { type: "agent_finished", agent_id: "a", status: "completed", tokens: 700 }),
  event(7, { type: "log", text: "<b>done</b>" }),
  event(8, { type: "run_finished", status: "completed" }),
];

test("phases and agents follow the recorded stream", () => {
  const waiting = applyWorkflowEvents(start, recorded.slice(0, 3));
  assert.equal(agentState(waiting.run.phases[0].agents[0]), "waiting for lease");
  const done = applyWorkflowEvents(start, recorded);
  const [agent] = done.run.phases[0].agents;
  assert.equal(done.run.phases[0].name, "Plan");
  assert.deepEqual([agent.profile, agent.model, agent.status, agent.tokens], ["scout", "local:m", "completed", 700]);
  assert.deepEqual(done.logs, ["<b>done</b>"]);
  assert.equal(done.run.status, "completed");
  assert.equal(budgetUsed(done.run), "700 of 2,000 tokens · 1 of 64 agents");
});

test("repeated and out of order events leave one row per agent", () => {
  const view = applyWorkflowEvents(applyWorkflowEvents(start, recorded), [...recorded].reverse());
  assert.equal(view.run.phases.length, 1);
  assert.equal(view.run.phases[0].agents.length, 1);
  assert.equal(view.run.last_seq, 8);
  assert.deepEqual(applyWorkflowEvents(start, [...recorded].reverse()), applyWorkflowEvents(start, recorded));
  assert.equal(missedEvents(start, recorded[2]), true);
  assert.equal(missedEvents(start, recorded[0]), false);
});

test("unknown kinds and statuses are ignored and long text is cut", () => {
  const queued = applyWorkflowEvents(start, recorded.slice(0, 2));
  const odd = applyWorkflowEvent(queued, event(4, { type: "agent_finished", agent_id: "a", status: "unknown", tokens: 1 }));
  assert.equal(odd.run.phases[0].agents[0].status, "queued");
  assert.deepEqual(applyWorkflowEvent(queued, event(4, { type: "unknown" })).run.phases, queued.run.phases);
  assert.equal(cut("a".repeat(5000)).length, TEXT_CHARS + 1);
  assert.equal(dotStatus("stopped"), "paused");
  assert.equal(dotStatus("failed"), "failed");
});
