// The "Waiting on you" list: every permission request, question and plan review of every session,
// subagents included, and the approvals queue, each listed once. It is derived here from what the
// window already holds; the daemon has no method for it.

import { sessionTitle, type Entry, type SessionState } from "@imperium/client";

import type { ApprovalItem } from "./approvals.ts";

export type WaitingItem = { key: string } & (
  | { kind: "ask"; sessionId: string; title: string; entry: Extract<Entry, { kind: "permission" | "questions" }> }
  | { kind: "plan"; sessionId: string; title: string; requestId: number; plan: string }
  | { kind: "approval"; approval: ApprovalItem }
);

/** What the user can still answer. A request an agent also queued as an approval is listed by its
 * session's card, which can do everything the approval's can. */
export function waitingItems(sessions: Readonly<Record<string, SessionState>>, approvals: readonly ApprovalItem[]): WaitingItem[] {
  const items = new Map<string, WaitingItem>();
  for (const [sessionId, session] of Object.entries(sessions)) {
    const title = sessionTitle(session);
    for (const entry of session.entries) {
      if ((entry.kind === "permission" || entry.kind === "questions") && !entry.answered) {
        const key = `${sessionId}:${entry.kind}:${entry.requestId}`;
        items.set(key, { key, kind: "ask", sessionId, title, entry });
      }
    }
    for (const review of session.planReviews ?? []) {
      const key = `${sessionId}:plan:${review.requestId}`;
      items.set(key, { key, kind: "plan", sessionId, title, requestId: review.requestId, plan: review.plan });
    }
  }
  for (const approval of approvals) {
    if (approval.withdrawn !== undefined) continue;
    const inSession = approval.kind === "question" ? "questions" : "permission";
    if (approval.session_id && approval.request_id !== undefined && items.has(`${approval.session_id}:${inSession}:${approval.request_id}`)) continue;
    const key = `approval:${approval.id}`;
    items.set(key, { key, kind: "approval", approval });
  }
  return [...items.values()];
}
