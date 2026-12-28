// Sending to the open session: a message, a slash command, the answer to a budget question, and
// changes to messages waiting in its queue.

import type { Attachment, BuiltinCommand, SendMode, SessionSendParams } from "@imperium/protocol";
import type { DaemonClient, Sent } from "@imperium/client";

import { attachedCaller, type Caller } from "../../daemon/userCall.ts";
import { budgetStop } from "../../models/budgets.ts";
import { queueParams, type QueueChange } from "../../sessions/queue.ts";
import { builtinParams } from "../../sessions/slash.ts";
import { changeSession, turnCaller, type SessionCtx } from "./context.ts";
import { control } from "./controls.ts";
import { deliverBudgetedSend, onOriginConnection } from "./sendAttempts.ts";

/** Shows the optimistic message until the daemon acknowledges it or this attempt fails. */
function showPendingSend(ctx: SessionCtx, { session_id: id, text, mode }: SessionSendParams): () => void {
  const pending: Sent = { text, since: Date.now(), budget: null };
  if (mode !== "steer") {
    changeSession(ctx, id, (session) => (session.busy || session.sent ? session : { ...session, sent: pending }));
  }
  return () => changeSession(ctx, id, (session) => (session.sent === pending ? { ...session, sent: null } : session));
}

/** Keeps the original payload and composer completion pending across the budget decision. */
export const sendWithBudget = (ctx: SessionCtx, daemon: DaemonClient, params: SessionSendParams, caller?: Caller) =>
  deliverBudgetedSend(params, {
    call: (request) => {
      const dispatch = () => (caller ?? turnCaller(ctx, params.session_id, daemon)).call("session.send", request);
      return request.confirm_budget ? onOriginConnection(daemon, attachedCaller, dispatch) : dispatch();
    },
    ask: (message) => ctx.askSendBudget({
      sessionId: params.session_id,
      text: params.text,
      message,
      attachments: params.attachments,
    }, daemon),
    showPending: () => showPendingSend(ctx, params),
    report: (error) => ctx.report(error, "Could not send the message"),
  });

/** Sends a message: it starts a turn, waits in the queue while one runs, or (steer) joins it. */
export const send = (ctx: SessionCtx) => (text: string, mode: SendMode, attachments: Attachment[] = []) => {
  const { client, selected } = ctx;
  if (!client || !selected) return Promise.resolve(false);
  const params: SessionSendParams = {
    session_id: selected,
    text,
    mode,
    typed: true,
    ...(attachments.length > 0 ? { attachments } : {}),
  };
  return sendWithBudget(ctx, client, params);
};

/** A slash command (`/init`, `/code-review`, `/security-review`): the daemon sends its built-in prompt as a user turn. */
export const runBuiltin = (ctx: SessionCtx) => async (command: BuiltinCommand | "add_dir", args: string): Promise<boolean> => {
  const { client, selected } = ctx;
  if (!client || !selected) return false;
  // Not a turn: the user grants this session's file tools one more folder.
  if (command === "add_dir") {
    return control(ctx)(selected, { action: "add_directory", directory: args }).then(
      () => true,
      (error: unknown) => {
        ctx.report(error, "Could not add the folder");
        return false;
      },
    );
  }
  const params = builtinParams(selected, command, args);
  const caller = turnCaller(ctx, selected, client);
  try {
    await caller.call("session.builtin", params);
    return true;
  } catch (error) {
    const stop = budgetStop(error);
    // A used-up budget that asks first: go ahead only when the user confirms.
    if (stop?.action !== "ask") {
      if (!stop || stop.action === "block") ctx.report(error, "Could not run the command");
      return false;
    }
    const confirmed = await ctx.confirm({
      title: "Run past the budget?",
      body: stop.message,
      confirmLabel: "Run anyway",
      cancelLabel: "Don't run",
    });
    if (!confirmed) return false;
    return onOriginConnection(client, attachedCaller, () =>
      caller.call("session.builtin", { ...params, confirm_budget: true }),
    ).then(
      () => true,
      (retryError: unknown) => {
        ctx.report(retryError, "Could not run the command");
        return false;
      },
    );
  }
};

/**
 * Edits, removes, or steers a queued message. Every window, detached panels included, follows
 * the daemon's `queue_changed`, so the change shows in all of them; a refused change (editing a
 * message that is steering, or one already delivered) is reported.
 */
export const changeQueued = (ctx: SessionCtx) => (id: string, change: QueueChange) => {
  const { client, selected } = ctx;
  if (!client || !selected) return;
  turnCaller(ctx, selected, client).call("session.queue", queueParams(selected, id, change)).catch(ctx.fail("Could not change the queued message"));
};
