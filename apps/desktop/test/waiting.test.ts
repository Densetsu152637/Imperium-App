import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { SessionState } from "@imperium/client";

import { waitingItems } from "../src/sessions/waiting.ts";

const session = (entries: unknown[], planReviews?: { requestId: number; plan: string }[]) =>
  ({ summary: { session_id: "s", title: "s" }, entries, planReviews }) as unknown as SessionState;

const permission = (requestId: number, answered = false) => ({ kind: "permission", agentId: "task-1", requestId, answered, summary: "x", tool: "t" });

describe("waitingItems", () => {
  it("lists each open ask and plan review once, with the approvals no session card covers", () => {
    const items = waitingItems({ s: session([permission(1), permission(2, true)], [{ requestId: 3, plan: "p" }]) }, [
      { id: 10, kind: "tool", summary: "x", requested_at: "", session_id: "s", request_id: 1 },
      { id: 11, kind: "push", summary: "push", requested_at: "" },
      { id: 12, kind: "push", summary: "gone", requested_at: "", withdrawn: "late" },
    ]);
    assert.deepStrictEqual(items.map((item) => item.key), ["s:permission:1", "s:plan:3", "approval:11"]);
  });
});
