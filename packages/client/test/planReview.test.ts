// A plan review in the transcript (src/sessions/sessions.ts): shown until the daemon resolves it,
// also for a client that replays the history. Run with `pnpm -F @imperium/client test`.

import assert from "node:assert/strict";
import { test } from "node:test";

import type { AgentEvent, SessionSummary } from "@imperium/protocol";

import { applyEvent, newSession } from "../src/sessions/sessions.ts";

const summary = { session_id: "s1", project_dir: "/work", folders: ["/work"], model: "fake:m", title: "One", status: "idle" } as unknown as SessionSummary;

const event = (body: Record<string, unknown>): AgentEvent => ({ agent_id: "root", event: body }) as unknown as AgentEvent;

test("a plan review waits until it is resolved", () => {
  const review = (state: ReturnType<typeof newSession>) => {
    const entry = state.entries.find((one) => one.kind === "plan_review");
    assert.ok(entry && entry.kind === "plan_review");
    return entry;
  };
  const waiting = applyEvent(newSession(summary), event({ type: "plan_review_requested", request_id: 7, plan: "do it" }));
  assert.equal(review(waiting).plan, "do it");
  assert.equal(review(waiting).answered, false);
  assert.equal(review(applyEvent(waiting, event({ type: "plan_review_resolved", request_id: 7 }))).answered, true);
  assert.equal(review(applyEvent(waiting, event({ type: "plan_review_resolved", request_id: 8 }))).answered, false);
});
