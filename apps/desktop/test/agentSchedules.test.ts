// The scheduled work on an agent's page: which rows it lists and what a new one stores.

import assert from "node:assert/strict";
import { test } from "node:test";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

await import(new URL("../../../packages/ui/test/register.mjs", import.meta.url).href);
const { AgentSchedulesView, newAgentTask, schedulesFor } = await import("../src/panels/agents/AgentSchedules.tsx");

const agent = { id: "a1", name: "Planner" };
const row = (id: string, origin: string, to: string, over: Record<string, unknown> = {}) => ({
  id,
  origin,
  environment: "e1",
  trigger: "every 1d",
  task: { to_agent: to },
  ...over,
});

test("a task from the form is stored for the agent's id", () => {
  const { task } = newAgentTask(agent, "e1", "digest", "Summarise", "1d");
  assert.equal(task.to_agent, "a1");
  assert.equal(task.environment, "e1");
  assert.deepEqual(task.triggers, [{ kind: "every", interval: "1d" }]);
});

test("the page lists the agent's schedules with their last outcome", () => {
  const rows = [
    row("stored", "user", "a1", { last_run: "2026-01-01T00:00:00Z", last_outcome: "not_delivered", last_outcome_reason: "gone" }),
    row("renamed", "user", "Planner"),
    row("config", "config", "planner"),
    row("other", "user", "a2"),
  ] as never[];
  const listed = schedulesFor(rows, agent);
  assert.deepEqual(
    listed.map((entry) => entry.id),
    ["stored", "config"],
  );
  const markup = renderToStaticMarkup(
    createElement(AgentSchedulesView, { rows: listed, error: null, onAdd: () => {}, onRemove: () => {} }),
  );
  assert.match(markup, /not delivered .*gone/);
  assert.match(markup, /set in the configuration file/);
  assert.equal(markup.match(/>Remove</g)?.length, 1);
});
