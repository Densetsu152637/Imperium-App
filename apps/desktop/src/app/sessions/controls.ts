// `session.control` and what the session's header and list rows ask of it: pin, rename, archive,
// stop and resume, and the model, effort and permission mode of the open session.

import type { HostedPreview, ResumePolicy, SessionControlParams, SessionControlResult } from "@imperium/protocol";

import { callGated, wideningCaller } from "../../daemon/userCall.ts";
import type { Effort, PermissionMode } from "../../panels/ModelSelect.tsx";
import type { SessionMode } from "../../sessions/sessionMode.ts";
import { notConnected, patchSummary, turnCaller, type SessionCtx } from "./context.ts";

/** One `session.control` call; fields left out are null, as the daemon expects. */
export const control = (ctx: SessionCtx) => (sessionId: string, params: Partial<Omit<SessionControlParams, "session_id">>) => {
  const { client } = ctx;
  if (!client) return Promise.reject(notConnected());
  const full: SessionControlParams = {
    session_id: sessionId,
    action: "set_resume_policy",
    resume_policy: null,
    repo: null,
    pull_request: null,
    model: null,
    ...params,
  };
  // A permission mode change is the user's own call (`wideningCaller`), and so are
  // archiving and resuming a session that reaches further than a plain one; the rest is not.
  const resumes = full.action === "resume" || full.action === "resume_now" || full.action === "unarchive";
  return full.action === "set_permission_mode" || full.action === "set_mode" || full.action === "add_directory"
    ? wideningCaller(client).call<SessionControlResult>("session.control", full)
    : resumes
      ? turnCaller(ctx, sessionId, client).call<SessionControlResult>("session.control", full)
      : full.action === "archive"
        ? callGated<SessionControlResult>(client, "session.control", full)
        : client.call<SessionControlResult>("session.control", full);
};

/** Pins or unpins a session in the list; the row follows once the daemon has taken it. */
export const setSessionPinned = (ctx: SessionCtx) => (sessionId: string, pinned: boolean) => {
  control(ctx)(sessionId, { action: "set_pinned", pinned }).then(() => patchSummary(ctx, sessionId, { pinned }), ctx.fail("Could not pin the session"));
};

/** Renames a session; `session.updated` brings the title it keeps (generated again when cleared). */
export const renameSession = (ctx: SessionCtx) => (sessionId: string, title: string) => {
  if (title) patchSummary(ctx, sessionId, { title });
  control(ctx)(sessionId, { action: "rename", title }).catch(ctx.fail("Could not rename the session"));
};

/** Archives a session, or resumes an archived one (which this window then follows afresh). */
export const setSessionArchived = (ctx: SessionCtx) => (sessionId: string, archived: boolean) => {
  if (!archived) ctx.known.current.delete(sessionId);
  control(ctx)(sessionId, { action: archived ? "archive" : "unarchive" }).catch(ctx.fail("Could not change the session's archive state"));
};

/** Sets when the selected session resumes after a pause; a refusal is reported. */
export const setResumePolicy = (ctx: SessionCtx) => async (policy: ResumePolicy) => {
  if (!ctx.selected) return;
  const id = ctx.selected;
  try {
    await control(ctx)(id, { action: "set_resume_policy", resume_policy: policy });
    patchSummary(ctx, id, { resume_policy: policy });
  } catch (error) {
    ctx.report(error, "Could not change when the session resumes");
  }
};

/** Resumes the selected session at once, whatever its resume policy says. */
export const resumeNow = (ctx: SessionCtx) => () => {
  if (ctx.selected) control(ctx)(ctx.selected, { action: "resume_now" }).catch(ctx.fail("Could not resume the session"));
};

/** Stops all of the selected session's work, or resumes it; the status follows `status_changed`. */
export const stopSession = (ctx: SessionCtx) => (stop: boolean) => {
  if (ctx.selected) control(ctx)(ctx.selected, { action: stop ? "stop" : "resume" }).catch(ctx.fail("Could not stop or resume the session"));
};

/**
 * Switches the selected session's model without loading it; the next message loads it and
 * compacts the conversation first if it does not fit.
 * Rejects with the daemon's reason, which the model selector shows beside itself.
 */
export const setModel = (ctx: SessionCtx) => async (model: string, ask?: (preview: HostedPreview) => Promise<boolean>): Promise<SessionControlResult> => {
  if (!ctx.selected) throw new Error("No session is open.");
  const id = ctx.selected;
  // A hosted model picked for a local session is shown first; the pick carries that preview's token.
  const preview = (await control(ctx)(id, { action: "set_model", model, dry_run: true })).hosted_preview;
  if (preview && !ask) throw new Error("This session is local: pick the hosted model in the model selector, which shows what would be sent.");
  if (preview && !(await ask!(preview))) throw new Error("Stayed local.");
  const result = await control(ctx)(id, { action: "set_model", model, ...(preview ? { preview_token: preview.token } : {}) });
  patchSummary(ctx, id, { model: result.model ?? model, reasoning: result.reasoning ?? false, effort_sent: result.effort_sent });
  return result;
};

/**
 * Sets the selected session's reasoning effort from its agents' next model calls on.
 * Rejects with the daemon's reason, which the effort selector shows beside itself.
 */
export const setEffort = (ctx: SessionCtx) => async (effort: Effort): Promise<SessionControlResult> => {
  if (!ctx.selected) throw new Error("No session is open.");
  const id = ctx.selected;
  const result = await control(ctx)(id, { action: "set_effort", effort });
  patchSummary(ctx, id, { effort: result.effort ?? effort, effort_sent: result.effort_sent });
  return result;
};

/**
 * Switches the selected session between chat and code from its next turn on (the user's own
 * call). Rejects with the daemon's reason, which the mode selector shows beside itself.
 */
export const setSessionMode = (ctx: SessionCtx) => async (mode: SessionMode): Promise<SessionControlResult> => {
  if (!ctx.selected) throw new Error("No session is open.");
  const id = ctx.selected;
  const result = await control(ctx)(id, { action: "set_mode", mode });
  patchSummary(ctx, id, { mode: result.mode ?? mode, ...(result.harness ? { harness: result.harness } : {}) });
  return result;
};

/**
 * Sets the selected session's permission mode from its agents' next calls on.
 * Rejects with the daemon's reason, which the mode selector shows beside itself.
 */
export const setPermissionMode = (ctx: SessionCtx) => async (mode: PermissionMode): Promise<SessionControlResult> => {
  if (!ctx.selected) throw new Error("No session is open.");
  const id = ctx.selected;
  const result = await control(ctx)(id, { action: "set_permission_mode", permission_mode: mode });
  patchSummary(ctx, id, { permission_mode: result.permission_mode ?? mode });
  return result;
};
