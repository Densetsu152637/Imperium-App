// Branches of a session: continue from an earlier point, compare models side by side on branches,
// keep one branch of a comparison, and merge a branch back into its source.

import type {
  SessionBranchParams,
  SessionBranchResult,
  SessionCompareParams,
  SessionCompareResult,
  SessionComparePickParams,
  SessionMergeParams,
  SessionMergeResult,
  SessionSubscribeResult,
  SessionSummary,
} from "@imperium/protocol";
import { applyEvent, newSession, type DaemonClient } from "@imperium/client";
import { isAttachedDaemon, wideningCaller } from "../../daemon/userCall";

import { sessionOptions } from "../migrateProjects";
import { errorMessage } from "../../shared/errorMessage.ts";
import { notConnected, turnCaller, type SessionCtx } from "./context";

/** A branch to follow: its id, the session it came from, and the history event it left at. */
type BranchOrigin = { sessionId: string; from: SessionSummary; at: number };

/**
 * Follows a session the daemon made from another (a branch): subscribes to it and lists it at
 * once, with the summary the source implies until the daemon's own arrives.
 */
const adoptBranch = async (ctx: SessionCtx, daemon: DaemonClient, { sessionId, from, at }: BranchOrigin, extra: Partial<SessionSummary> = {}) => {
  ctx.known.current.add(sessionId);
  const summary: SessionSummary = {
    ...from,
    session_id: sessionId,
    title: `${from.title} (branch)`,
    status: "idle",
    status_detail: null,
    hold: null,
    pinned: false,
    archived: false,
    archived_at: null,
    created_at: Date.now(),
    branched_from: { session_id: from.session_id, at },
    comparison_id: undefined,
    ...extra,
  };
  const { history } = await daemon.call<SessionSubscribeResult>("session.subscribe", { session_id: sessionId });
  ctx.setSessions((all) => ({
    ...all,
    [sessionId]: history.reduce((state, event) => applyEvent(state, event, Date.now(), sessionOptions), newSession(summary, Date.now())),
  }));
};

/** Reads a session's history again: the turns a hand-over brought back were never sent as events. */
export const reloadHistory = (ctx: SessionCtx) => async (sessionId: string) => {
  const { client } = ctx;
  if (!client) return;
  const { history } = await client.call<SessionSubscribeResult>("session.subscribe", { session_id: sessionId });
  ctx.setSessions((all) => {
    const open = all[sessionId];
    if (!open) return all;
    return {
      ...all,
      [sessionId]: history.reduce((state, event) => applyEvent(state, event, Date.now(), sessionOptions), newSession(open.summary, Date.now())),
    };
  });
};

/** Branches the selected session at a history event and continues in the branch. */
export const branchFrom = (ctx: SessionCtx) => (at: number) => {
  const { client } = ctx;
  const source = ctx.selected ? ctx.sessionsRef.current[ctx.selected] : null;
  if (!client || !source) return;
  const params: SessionBranchParams = { session_id: source.summary.session_id, at, worktree: false };
  void (async () => {
    const made = await client.call<SessionBranchResult>("session.branch", params);
    await adoptBranch(ctx, client, { sessionId: made.session_id, from: source.summary, at });
    ctx.setCompareView(null);
    ctx.setSelected(made.session_id);
    // Branched at a message of the user's: it comes back to the composer to edit.
    if (made.prompt) ctx.setPrefill({ sessionId: made.session_id, text: made.prompt, nonce: Date.now() });
  })().catch(ctx.fail("Could not branch the session"));
};

/** Forks an imported session into an environment the user chose, and opens the fork. */
export const forkImported = (ctx: SessionCtx) => async (sessionId: string, environmentId: string, repositories: (string | null)[] = []) => {
  const { client } = ctx;
  const source = ctx.sessionsRef.current[sessionId];
  if (!client || !source) throw notConnected();
  const params: SessionBranchParams = { session_id: sessionId, environment_id: environmentId, worktree: false };
  // `checkpoint_repositories` is not a field of the typed params: the folder for each repository of the bundle's checkpoints.
  const picked = repositories.some(Boolean) ? { checkpoint_repositories: repositories } : {};
  const made = await wideningCaller(client).call<SessionBranchResult>("session.branch", { ...params, ...picked });
  await adoptBranch(
    ctx,
    client,
    { sessionId: made.session_id, from: source.summary, at: 0 },
    { title: `${source.summary.title} (fork)`, imported_from: undefined, environment_id: environmentId },
  );
  ctx.setSelected(made.session_id);
};

/** Sends one message to a branch of the selected session on each model, and shows the replies side by side. */
export const compareModels = (ctx: SessionCtx) => async (models: string[], message: string) => {
  const { client } = ctx;
  const source = ctx.selected ? ctx.sessionsRef.current[ctx.selected] : null;
  if (!client || !source) throw notConnected();
  // `typed`: the user wrote the message, so a leading `/<skill>` is expanded in each branch.
  const params: SessionCompareParams = { session_id: source.summary.session_id, message, models, typed: true };
  // Every branch copies the session's reach: the daemon answers only the user's own process then.
  const made = await turnCaller(ctx, source.summary.session_id, client).call<SessionCompareResult>("session.compare", params);
  const at = Math.max(0, source.eventCount - 1);
  // One branch at a time, in the daemon's order.
  await made.branches.reduce(
    (done, branch) =>
      done.then(() =>
        adoptBranch(ctx, client, { sessionId: branch.session_id, from: source.summary, at }, {
          model: branch.model,
          comparison_id: made.comparison_id,
          title: `${source.summary.title} · ${branch.model}`,
        }),
      ),
    Promise.resolve(),
  );
  ctx.setCompareView(made.comparison_id);
};

/** Asks the daemon what merging a branch into its source would do (`session.merge`, a dry run) and opens the dialog. */
export const openMerge = (ctx: SessionCtx) => (branch: string) => {
  const { client } = ctx;
  if (!client || !isAttachedDaemon(client)) return;
  const pending = { client, branch, result: null, error: null, busy: true };
  ctx.setMerging(pending);
  requestMerge(ctx, pending, true, false);
};

/** Merges the branch the dialog shows, after the user confirmed the dry run. */
export const runMerge = (ctx: SessionCtx) => (archiveBranch: boolean) => {
  const { client, merging: open } = ctx;
  if (!client || open?.client !== client || !open.result || open.busy || !isAttachedDaemon(client)) return;
  const pending = { ...open, busy: true, error: null };
  ctx.setMerging(pending);
  requestMerge(ctx, pending, false, archiveBranch);
};

function requestMerge(ctx: SessionCtx, pending: NonNullable<SessionCtx["merging"]>, dryRun: boolean, archiveBranch: boolean): void {
  const { branch, client } = pending;
  const params: SessionMergeParams = { session_id: branch, dry_run: dryRun, archive_branch: archiveBranch };
  // The server authorizes both the branch and source on the selected connection.
  const caller = turnCaller(ctx, branch, client);
  void caller
    .call<SessionMergeResult>("session.merge", params)
    .then((result) => finishMerge(ctx, pending, { result }))
    .catch((error: unknown) => finishMerge(ctx, pending, { error: errorMessage(error) }));
}

function finishMerge(ctx: SessionCtx, pending: NonNullable<SessionCtx["merging"]>, reply: { result: SessionMergeResult } | { error: string }) {
  if (!isAttachedDaemon(pending.client)) return;
  ctx.setMerging((now) => (now === pending ? { ...pending, ...reply, busy: false } : now));
}

/** Keeps one branch of a comparison and archives the others, then continues in it (and, with `merge`, offers to merge it back). */
export const keepBranch = (ctx: SessionCtx) => (comparisonId: string, sessionId: string, merge = false) => {
  const { client } = ctx;
  if (!client) return;
  const params: SessionComparePickParams = { comparison_id: comparisonId, session_id: sessionId };
  client
    .call("session.compare_pick", params)
    .then(() => {
      ctx.setCompareView(null);
      ctx.setSelected(sessionId);
      if (merge) openMerge(ctx)(sessionId);
    })
    .catch(ctx.fail("Could not keep the branch"));
};
