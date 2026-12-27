// A session's beginning and end, and which one is open: create one from the composer, open a
// worktree as one, choose one, move one to another project, delete one, and save one's transcript.

import { invoke, isTauri } from "@tauri-apps/api/core";

import type { SessionCreateParams, SessionCreateResult, SessionSendParams, SessionSubscribeResult, SessionSummary, WorktreeInfo } from "@imperium/protocol";
import { DEFAULT_RESUME_POLICY, newSession } from "@imperium/client";
import { viewTransition } from "@imperium/ui";
import { requestEditorLeave } from "../../editor/leave.ts";

import { callAsUser, isAttachedDaemon, userCaller, wideningCaller, widensRules, withAttachedDaemon } from "../../daemon/userCall";
import { createWithProfile } from "../../sessions/createWithProfile";
import { NATIVE, pinnedHarness, profileLabel } from "../../sessions/profiles";
import { environmentById } from "../../environments/byId";
import { environmentOf } from "../../panels/NavigationPanels";
import type { NewSessionOptions } from "../../panels/NewSessionPanel";
import { eraseSession } from "../../sessions/deleteSession";
import { exportSession } from "../../sessions/exportSession";
import { moveSession } from "../../sessions/moveSession";
import { notConnected, patchSummary, type SessionCtx } from "./context";
import { sendWithBudget } from "./messaging";
import { NO_CHIPS, retainFailedDraft } from "../../panels/composerSend";
import { kept } from "../../sessions/keptDrafts";

/** Whether the model `spec` (a table id or `<endpoint>:<model>`) can reason, from the model rows. */
const modelReasons = (ctx: SessionCtx, spec: string): boolean =>
  (ctx.modelTable?.models ?? []).some((row) => (row.spec === spec || row.id === spec) && row.reasoning) ||
  (ctx.localModels?.models ?? []).some((row) => `${row.runtime}:${row.id}` === spec && row.reasoning);

/** What a session just created is listed as, until the daemon's `session.created` notice brings the rest. */
const createdSummary = (
  ctx: SessionCtx,
  created: SessionCreateResult,
  fallbackFolder: string,
  readOnly: boolean,
  wide: boolean,
  harness: string | null,
): SessionSummary => ({
  session_id: created.session_id,
  project_dir: created.folders[0] ?? fallbackFolder,
  environment_id: created.environment_id,
  folders: created.folders,
  model: created.model,
  isolation: created.isolation,
  isolation_notice: created.isolation_notice,
  title: "",
  status: "idle",
  status_detail: null,
  resume_policy: DEFAULT_RESUME_POLICY,
  background: false,
  hold: null,
  persistent: false,
  archived: false,
  archived_at: null,
  created_at: Date.now(),
  worktrees: created.worktrees,
  pinned: false,
  read_only: readOnly,
  // Until the daemon's summary arrives: what the environment's own permissions say.
  reaches_further: wide,
  // Until the daemon's summary arrives: what the model rows say about the model.
  reasoning: created.model !== null && modelReasons(ctx, created.model),
  // Until the daemon's summary arrives: the profile it was created with.
  ...(harness === null ? {} : { harness: pinnedHarness(harness) }),
});

/**
 * Creates a session from the new-session composer and sends its first message; rejects with the
 * daemon's reason. A picked profile that the connection may not choose is shown as a failure and
 * the session runs on the native loop (sessions/createWithProfile.ts).
 */
export const createSession = (ctx: SessionCtx) => async ({ environmentId, model, worktree, subfolder, readOnly, profile, text }: NewSessionOptions) => {
  const { client } = ctx;
  const env = environmentById(ctx.environments, environmentId);
  if (!client || !env) throw notConnected();
  const params: SessionCreateParams = {
    environment_id: env.id,
    ...(model ? { model } : {}),
    ...(worktree ? { worktree: true } : {}),
    ...(subfolder ? { subfolder } : {}),
    ...(readOnly ? { read_only: true } : {}),
    ...(profile !== null ? { profile } : {}),
  };
  // A session in an environment whose own permissions allow more, or on a profile other than
  // native, is the user's own call: the daemon answers it only on the app's own connection, which
  // does not stay subscribed, so the webview subscribes itself afterwards. A server takes it on
  // this window's connection, which is the only one that reaches it.
  const wide = widensRules(env.permissions);
  const outcome = await createWithProfile({ webview: client, own: isTauri() && client.daemon?.server !== true ? userCaller : null }, params, wide);
  if (!outcome.ok) throw outcome.error;
  const { created, viaOwn, refused } = outcome.value;
  if (viaOwn) await client.call<SessionSubscribeResult>("session.subscribe", { session_id: created.session_id });
  if (refused !== null && profile !== null) ctx.report(new Error(`This connection may not choose a Ratio profile, so the session runs without one. Imperium Core said: ${refused}`), `${profileLabel(profile)} was not used`);
  ctx.known.current.add(created.session_id);
  const summary = createdSummary(ctx, created, env.folders[0], readOnly, wide, params.profile === undefined ? null : refused === null ? params.profile : NATIVE);
  ctx.setSessions((all) => ({ ...all, [created.session_id]: newSession(summary, Date.now()) }));
  ctx.setSelected(created.session_id);
  ctx.setEnvId(env.id);
  if (text) {
    // `typed`: the user wrote it, so a leading `/<skill>` is expanded.
    const first: SessionSendParams = { session_id: created.session_id, text, mode: "queue", typed: true };
    const restore = () => retainFailedDraft(kept, created.session_id, { text, chips: NO_CHIPS });
    // On the app's own connection: the session's summary is not in yet, and the daemon takes a
    // turn in a permission mode that asks nobody (which this window cannot tell) only there.
    void sendWithBudget(ctx, client, first, wideningCaller(client)).then((delivered) => {
      if (!delivered) restore();
    }, restore);
  }
};

/** Starts a session on a worktree's folder (the Worktrees panel's Open); `session.created` brings it into the list. */
export const openWorktree = (ctx: SessionCtx) => (row: WorktreeInfo) => {
  const { client } = ctx;
  if (!client) return;
  callAsUser<SessionCreateResult>(client, "session.create", { project_dir: row.path })
    .then((created) => window.setTimeout(() => ctx.setSelected(created.session_id), 1000))
    .catch(ctx.fail("Could not open the worktree"));
};

/** Deletes the session being asked about: only the app's own shell may ask the daemon to (`session_erase`). */
export const eraseAsked = (ctx: SessionCtx) => async () => {
  if (!ctx.deleting) return;
  if (!isTauri()) throw new Error("A session is deleted only from the desktop app.");
  await eraseSession(withAttachedDaemon(invoke), ctx.deleting);
};

/** Moves a session to another project, or answers what it would allow there. */
export const moveToProject = (ctx: SessionCtx) => async (sessionId: string, project: string, accepted: string[]) => {
  const { client } = ctx;
  if (!client || !isAttachedDaemon(client)) throw notConnected();
  const result = await moveSession(client, sessionId, project, accepted);
  if (!isAttachedDaemon(client)) throw notConnected();
  // Its row moves now; the daemon's own summary follows.
  if (result.moved) patchSummary(ctx, sessionId, { environment_id: project });
  return result;
};

/** Saves a session's transcript as Markdown or JSON through the save dialog (a download in a browser). */
export const exportSessionTranscript = (ctx: SessionCtx) => (sessionId: string, format: "markdown" | "json") => {
  const { client } = ctx;
  if (!client) return;
  const confirmWarning = (warning: string) =>
    ctx.confirm({ title: "Save the transcript anyway?", body: warning, confirmLabel: "Save anyway", tone: "danger" });
  exportSession(client, sessionId, format, confirmWarning).catch(ctx.fail("Could not export the transcript"));
};

/**
 * Opens a session; new sessions then start in its environment. `then` runs with the same update
 * (a search hit to scroll to). The session column cross-fades (docs/22, Motion).
 */
export const selectSession = (ctx: SessionCtx) => (sessionId: string, then?: () => void) => requestEditorLeave(() => switchTo(ctx, sessionId, then));

const switchTo = (ctx: SessionCtx, sessionId: string, then?: () => void) => {
  viewTransition(() => {
    ctx.setSearchFocus(null);
    ctx.setCompareView(null);
    ctx.setSelected(sessionId);
    // New sessions start in the environment the user is working in.
    const picked = ctx.sessions[sessionId];
    const env = picked ? environmentOf(picked, ctx.environments) : null;
    if (env) ctx.setEnvId(env.id);
    then?.();
  });
};

/** Opens a session at a search hit, which its transcript scrolls to. */
export const openSearchHit = (ctx: SessionCtx) => (sessionId: string, index: number) => {
  selectSession(ctx)(sessionId, () => ctx.setSearchFocus({ sessionId, index, nonce: Date.now() }));
};
