import assert from "node:assert/strict";
import { test } from "node:test";
import type { AgentEvent, SessionSummary } from "@imperium/protocol";

import { applyEvent, newSession } from "../src/sessions/sessions.ts";

const summary = {
  session_id: "s1",
  project_dir: "/work",
  folders: ["/work"],
  model: "fake:m",
  title: "One",
  status: "idle",
} as unknown as SessionSummary;

const event = (body: Record<string, unknown>): AgentEvent =>
  ({ agent_id: "root", event: body }) as unknown as AgentEvent;

test("interrupted streamed text stays once in history and only its matching steer marks it", () => {
  const history = [
    event({ type: "turn_started", text: "first" }),
    event({ type: "text_delta", text: "partial " }),
    event({ type: "text_delta", text: "reply" }),
    event({ type: "queue_changed", messages: [{ id: "q1", text: "change direction", steer: true }] }),
    event({ type: "steered", id: "q1", text: "change direction", paused: [], interrupted_model: true }),
    event({ type: "text_delta", text: "finished response" }),
    event({ type: "steered", id: "q2", text: "one more thing", paused: [] }),
  ];

  const live = history.reduce((state, next) => applyEvent(state, next, 0), newSession(summary));
  const reopened = history.reduce((state, next) => applyEvent(state, next, 0), newSession(summary));
  assert.deepEqual(live.entries, reopened.entries);
  assert.equal(live.entries.filter((entry) => entry.kind === "steer").length, 2);
  assert.deepEqual(
    live.entries.flatMap((entry) =>
      entry.kind === "assistant" ? [{ text: entry.text, interrupted: entry.interrupted }] : [],
    ),
    [
      { text: "partial reply", interrupted: true },
      { text: "finished response", interrupted: undefined },
    ],
  );
});
