// The daemon's notifications, one handler per method. `notificationHandlers` resolves them once
// per connection; the connection then routes each notice to its handler by method name.

import type {
  ApprovalInfo,
  ApprovalWithdrawnParams,
  AutofixEventParams,
  BudgetAlert,
  BudgetsResult,
  DownloadJob,
  EnvironmentListResult,
  InitiativeNotice,
  NoticesListResult,
  LocalModelListResult,
  ModelResidency,
  RuntimeInstallJob,
  SessionEventParams,
  SessionRequestListResult,
  SessionSubscribeResult,
  SessionSummary,
} from "@imperium/protocol";
import { applyEvent, applyResidency, newSession, sessionTitle, type DaemonClient } from "@imperium/client";

import { budgetNotice } from "../../models/budgets";
import { downloadNotice, initiativeNotice, sessionNotice } from "../../shared/attention";
import { failureNotice } from "../../shared/failureNotices";
import { withdrawApproval } from "../../sessions/approvals";
import { notify } from "../../shared/notify";
import { openRequests } from "../../sessions/requests";
import { sessionOptions } from "../migrateProjects";
import type { ConnectionSinks } from "./sinks";

/** Handles one notification's `params`. */
export type NotificationHandler = (params: unknown) => void;

/** What the handlers of one connection work with, besides the window's sinks. */
export type NotificationContext = ConnectionSinks & {
  client: Pick<DaemonClient, "call">;
  /** Sessions this window already follows. */
  known: { current: Set<string> };
  /** Downloads already announced, so repeated progress reports for a finished one stay quiet. */
  announcedDownloads: { current: Set<string> };
  /** Whether this connection is still the window's current one. */
  live: () => boolean;
  /** Takes a session event: held while sessions are being restored, applied in order afterwards. */
  onSessionEvent: (params: SessionEventParams) => void;
};

const approvalRequested = (ctx: NotificationContext): NotificationHandler => (params) => {
  const approval = params as ApprovalInfo;
  if (!ctx.isDetached) {
    void notify({ kind: "approval", title: "Approval needed", body: approval.summary }, ctx.settingsRef.current);
  }
  ctx.setApprovals((all) => [...all.filter((a) => a.id !== approval.id), approval]);
};

/** A request taken back unanswered stays listed with its reason, and can no longer be answered. */
const approvalWithdrawn = (ctx: NotificationContext): NotificationHandler => (params) => {
  ctx.setApprovals((all) => withdrawApproval(all, params as ApprovalWithdrawnParams));
};

/** The stored notices already raised, by id, so a reconnect does not raise them again. */
const raisedNotices = new Set<string>();

function raiseInitiative(ctx: Pick<NotificationContext, "isDetached" | "settingsRef">, notice: InitiativeNotice): void {
  if (ctx.isDetached || (notice.id && raisedNotices.has(notice.id))) return;
  if (notice.id) raisedNotices.add(notice.id);
  void notify(initiativeNotice(notice), ctx.settingsRef.current);
}

/** Raises the agent notices stored while no client was connected. */
export async function deliverStoredNotices(client: Pick<DaemonClient, "call">, ctx: Pick<NotificationContext, "isDetached" | "settingsRef">): Promise<void> {
  if (ctx.isDetached) return;
  // A daemon from before stored notices refuses the call.
  const result = await client.call<NoticesListResult>("notices.list", { unread_only: true }).catch(() => null);
  for (const notice of result?.notices ?? []) raiseInitiative(ctx, notice);
}

const initiative = (ctx: NotificationContext): NotificationHandler => (params) => {
  raiseInitiative(ctx, params as InitiativeNotice);
};

/** Only failures, once per repeat window: a toast, and a system notice when in the background. */
const autofixEvent = (ctx: NotificationContext): NotificationHandler => (params) => {
  const shown = ctx.isDetached ? null : failureNotice(params as AutofixEventParams, ctx.failureMemory.current, Date.now());
  if (!shown) return;
  ctx.setFailureToasts((all) => [...all.slice(-3), { ...shown.toast, tone: "danger" }]);
  if (shown.notice) void notify(shown.notice, ctx.settingsRef.current);
};

const budgetAlert = (ctx: NotificationContext): NotificationHandler => (params) => {
  if (!ctx.isDetached) void notify(budgetNotice(params as BudgetAlert), ctx.settingsRef.current);
};

const environmentsChanged = (ctx: NotificationContext): NotificationHandler => (params) => {
  const listing = params as EnvironmentListResult;
  ctx.setEnvironments(listing.environments);
  ctx.setGitEnvironments(listing.git ?? []);
};

const sessionDeleted = (ctx: NotificationContext): NotificationHandler => (params) => {
  const { session_id } = params as { session_id: string };
  ctx.known.current.delete(session_id);
  ctx.setSessions((all) => {
    const { [session_id]: _gone, ...rest } = all;
    return rest;
  });
  // Whatever showed it closes: its transcript, a subagent's log, a delete asked about it.
  ctx.setSelected((open) => (open === session_id ? null : open));
  ctx.setAgentView((open) => (open?.sessionId === session_id ? null : open));
  ctx.setDeleting((asked) => (asked === session_id ? null : asked));
};

/** Keeps the session list's count of open requests as the daemon reports them. */
const requestsChanged = (ctx: NotificationContext): NotificationHandler => (params) => {
  const { session_id, items } = params as SessionRequestListResult;
  ctx.setSessions((all) =>
    all[session_id]
      ? { ...all, [session_id]: { ...all[session_id], summary: { ...all[session_id].summary, open_requests: openRequests(items) } } }
      : all,
  );
};

/** Puts the daemon's summary on a session this window lists. */
const takeSummary = (ctx: NotificationContext, summary: SessionSummary) =>
  ctx.setSessions((all) => (all[summary.session_id] ? { ...all, [summary.session_id]: { ...all[summary.session_id], summary } } : all));

const sessionUpdated = (ctx: NotificationContext): NotificationHandler => (params) => takeSummary(ctx, params as SessionSummary);

/** Follows a session another window or agent created; one this window created only takes the fuller summary. */
const followCreated = async (ctx: NotificationContext, summary: SessionSummary) => {
  if (!ctx.live()) return;
  if (ctx.known.current.has(summary.session_id)) {
    // One this window created: take the daemon's fuller summary (title, resume policy).
    takeSummary(ctx, summary);
    return;
  }
  ctx.known.current.add(summary.session_id);
  const { history } = await ctx.client.call<SessionSubscribeResult>("session.subscribe", { session_id: summary.session_id });
  ctx.setSessions((all) => ({
    ...all,
    [summary.session_id]: history.reduce((state, event) => applyEvent(state, event, Date.now(), sessionOptions), newSession(summary, Date.now())),
  }));
};

const sessionCreated = (ctx: NotificationContext): NotificationHandler => (params) => {
  // Give a session this window is creating time to register before following it.
  window.setTimeout(() => followCreated(ctx, params as SessionSummary), 500);
};

const modelResidency = (ctx: NotificationContext): NotificationHandler => {
  let listingRequest = 0;
  return (params) => {
    const move = params as ModelResidency;
    ctx.setResidency((all) => applyResidency(all, move, Date.now()));
    if (move.reason !== "crashed" && !(move.ok && move.action === "load" && move.reason === "request")) return;
    const request = ++listingRequest;
    void ctx.client.call<LocalModelListResult>("models.local").then(
      (models) => {
        // The daemon can finish an older read after a newer recovery snapshot.
        if (request === listingRequest && ctx.live()) ctx.setLocalModels(models);
      },
      () => undefined,
    );
  };
};

const downloadProgress = (ctx: NotificationContext): NotificationHandler => (params) => {
  const job = params as DownloadJob;
  const notice = downloadNotice(job);
  if (notice && !ctx.isDetached && !ctx.announcedDownloads.current.has(job.job_id)) {
    ctx.announcedDownloads.current.add(job.job_id);
    void notify(notice, ctx.settingsRef.current);
  }
};

const sessionEvent = (ctx: NotificationContext): NotificationHandler => (raw) => {
  const params = raw as SessionEventParams;
  ctx.modBus.emit(params);
  const session = ctx.sessionsRef.current[params.session_id];
  const notice = !ctx.isDetached && session ? sessionNotice(params.session_id, sessionTitle(session), params.agent_id, params.event) : null;
  if (notice) void notify(notice, ctx.settingsRef.current);
  ctx.onSessionEvent(params);
};

/**
 * The handler of each notification method, resolved once for a connection. A method with no entry
 * is one this window does not act on.
 */
export function notificationHandlers(ctx: NotificationContext): ReadonlyMap<string, NotificationHandler> {
  return new Map<string, NotificationHandler>([
    ["approval.requested", approvalRequested(ctx)],
    ["approval.withdrawn", approvalWithdrawn(ctx)],
    ["budgets.changed", (params) => ctx.setBudgets(params as BudgetsResult)],
    ["initiative.notice", initiative(ctx)],
    ["autofix.event", autofixEvent(ctx)],
    ["budgets.alert", budgetAlert(ctx)],
    ["environments.changed", environmentsChanged(ctx)],
    ["session.deleted", sessionDeleted(ctx)],
    ["session.updated", sessionUpdated(ctx)],
    ["session.requests_changed", requestsChanged(ctx)],
    ["session.created", sessionCreated(ctx)],
    ["runtime.install_progress", (params) => ctx.setRuntimeInstall(params as RuntimeInstallJob)],
    ["model.residency", modelResidency(ctx)],
    ["models.download_progress", downloadProgress(ctx)],
    ["session.event", sessionEvent(ctx)],
  ]);
}
