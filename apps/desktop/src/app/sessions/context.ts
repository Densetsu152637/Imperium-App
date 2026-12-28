// What the session actions work with: the connection, the open session, the session store's
// setters and the ways to report a failure. Each action takes this context and nothing else of
// the window, so it can be read (and tested) on its own.

import type { Dispatch, RefObject, SetStateAction } from "react";

import type { EnvironmentInfo, LocalModelListResult, ModelListResult, SessionMergeResult, SessionSummary } from "@imperium/protocol";
import type { DaemonClient, SessionState } from "@imperium/client";
import type { ConfirmOptions } from "@imperium/ui";

import { turnCallerFor, wideningCaller } from "../../daemon/userCall.ts";
import type { Report } from "../useFailures.ts";
import type { BudgetPrompt } from "./sendAttempts.ts";

type Setter<T> = Dispatch<SetStateAction<T>>;

/** The merge dialog's state: the branch, the daemon's dry run (then the merge's own result) and why it refused. */
export type Merging = { client: DaemonClient; branch: string; result: SessionMergeResult | null; error: string | null; busy: boolean } | null;

/** The session search hit to scroll to, until another session is chosen. */
export type SearchFocus = { sessionId: string; index: number; nonce: number } | null;

/** The state and services the session actions read and write, as of this render. */
export type SessionCtx = {
  client: DaemonClient | null;
  /** The open session's id. */
  selected: string | null;
  sessions: Record<string, SessionState>;
  /** The latest sessions, for work that finishes after this render. */
  sessionsRef: RefObject<Record<string, SessionState>>;
  /** Sessions this window already follows (connection/useConnection.ts). */
  known: RefObject<Set<string>>;
  environments: EnvironmentInfo[];
  modelTable: ModelListResult | null;
  localModels: LocalModelListResult | null;
  /** The session a "Delete…" is waiting on the user's confirmation for. */
  deleting: string | null;
  merging: Merging;
  setSessions: Setter<Record<string, SessionState>>;
  setSelected: Setter<string | null>;
  setAgentView: Setter<{ sessionId: string; agentId: string } | null>;
  setCompareView: Setter<string | null>;
  setPrefill: Setter<{ sessionId: string; text: string; nonce: number } | null>;
  setEnvId: Setter<string | null>;
  setMerging: Setter<Merging>;
  setSearchFocus: Setter<SearchFocus>;
  /** Asks the user a yes/no question in the app's own dialog. */
  confirm: (options: ConfirmOptions) => Promise<boolean>;
  askSendBudget: (prompt: BudgetPrompt, source: DaemonClient) => Promise<boolean>;
  report: Report;
  fail: (title: string) => (error: unknown) => void;
};

/** The rejection every action that needs the daemon gives while it is away. */
export const notConnected = () => new Error("Imperium Core is not connected.");

/**
 * The connection a turn in `sessionId` is started or steered on (`turnCallerFor`): the app's own
 * when the daemon's summary says the session reaches further than a plain one, else the
 * webview's. On a server both are the window's connection (`wideningCaller`).
 */
export const turnCaller = (ctx: SessionCtx, sessionId: string, daemon: Pick<DaemonClient, "call" | "daemon">) =>
  turnCallerFor(ctx.sessionsRef.current[sessionId]?.summary, wideningCaller(daemon), daemon);

/** Changes one session's state here, if it is listed. */
export const changeSession = (ctx: SessionCtx, id: string, change: (session: SessionState) => SessionState) =>
  ctx.setSessions((all) => (all[id] ? { ...all, [id]: change(all[id]) } : all));

/** Changes fields of one session's summary here, if it is listed. */
export const patchSummary = (ctx: SessionCtx, id: string, patch: Partial<SessionSummary>) =>
  changeSession(ctx, id, (session) => ({ ...session, summary: { ...session.summary, ...patch } }));
