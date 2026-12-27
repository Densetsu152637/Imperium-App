// On a server every answer goes to the connection that showed the request; on this computer's
// daemon it goes on the app's own connection (`wideningCaller`).
import type { BrowserSiteChoice, PermissionDecision, PermissionRule } from "@imperium/protocol";
import { markAnswered, markQuestionsAnswered, type DaemonClient, type SessionState } from "@imperium/client";

import { isAttachedDaemon, wideningCaller } from "../../daemon/userCall";
import { modJustSwitched } from "../../mods/switchGuard";
import type { SessionCtx } from "./context";

async function accepted(answer: Promise<unknown>): Promise<void> {
  const result = await answer;
  // SessionRespond and SessionAnswer both return the protocol's empty Accepted object.
  if (typeof result !== "object" || result === null || Array.isArray(result) || Object.keys(result).length !== 0) {
    throw new Error("Imperium Core did not acknowledge the answer.");
  }
}

function mark(ctx: SessionCtx, client: DaemonClient, sessionId: string, change: (session: SessionState) => SessionState): void {
  ctx.setSessions((all) =>
    isAttachedDaemon(client) && all[sessionId] ? { ...all, [sessionId]: change(all[sessionId]) } : all,
  );
}

function report(ctx: SessionCtx, client: DaemonClient, title: string, error: unknown): void {
  if (isAttachedDaemon(client)) ctx.fail(title)(error);
}

/** Answers a permission request of the open session. */
export const respond = (ctx: SessionCtx) => async (requestId: number, decision: PermissionDecision, siteChoice?: BrowserSiteChoice, sessionId?: string) => {
  const { client } = ctx;
  const selected = sessionId ?? ctx.selected;
  if (!client || !selected || !isAttachedDaemon(client)) return;
  // Denying grants nothing, so a recent switch from a mod does not hold it back.
  if (decision !== "deny" && modJustSwitched()) return;
  try {
    await accepted(wideningCaller(client).call("session.respond", { session_id: selected, request_id: requestId, decision, ...(siteChoice ? { site_choice: siteChoice } : {}) }));
    mark(ctx, client, selected, (session) => markAnswered(session, requestId, decision));
  } catch (error) {
    report(ctx, client, "Could not send your answer", error);
  }
};

/** Saves a rule for a legacy daemon, then answers the request on the same connection. */
export const alwaysAllow = (ctx: SessionCtx) => async (requestId: number, rule: PermissionRule, sessionId?: string) => {
  const { client } = ctx;
  const selected = sessionId ?? ctx.selected;
  if (!client || !selected || !isAttachedDaemon(client) || modJustSwitched()) return;
  const caller = wideningCaller(client);
  try {
    await caller.call("permissions.add_rule", { session_id: selected, rule });
    if (!isAttachedDaemon(client)) return;
    await accepted(caller.call("session.respond", { session_id: selected, request_id: requestId, decision: "allow" }));
    mark(ctx, client, selected, (session) => markAnswered(session, requestId, "allow"));
  } catch (error) {
    report(ctx, client, "Could not save the permission rule", error);
  }
};

/** Answers the questions an agent of the open session asked. */
export const answer = (ctx: SessionCtx) => async (requestId: number, answers: string[], sessionId?: string) => {
  const { client } = ctx;
  const selected = sessionId ?? ctx.selected;
  if (!client || !selected || !isAttachedDaemon(client) || modJustSwitched()) return;
  try {
    await accepted(wideningCaller(client).call("session.answer", { session_id: selected, request_id: requestId, answers }));
    mark(ctx, client, selected, (session) => markQuestionsAnswered(session, requestId));
  } catch (error) {
    report(ctx, client, "Could not send your answers", error);
  }
};

/** Answers a plan review of the open session. The daemon's `plan_review_resolved` closes it. */
export const reviewPlan = (ctx: SessionCtx) => async (requestId: number, approved: boolean, plan?: string, comment?: string) => {
  const { client, selected } = ctx;
  if (!client || !selected || !isAttachedDaemon(client)) return;
  // Refusing grants nothing, so a recent switch from a mod does not hold it back.
  if (approved && modJustSwitched()) return;
  try {
    await accepted(
      wideningCaller(client).call("session.plan_review_respond", { session_id: selected, request_id: requestId, approved, plan, comment }),
    );
  } catch (error) {
    report(ctx, client, "Could not send your answer", error);
  }
};
