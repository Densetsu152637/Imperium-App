// What the app knows of each paired computer, as a reducer over what the native side and the
// computers report. No React and no Tauri here, so the rules are tested without either.

import type {
  ApprovalInfo,
  ApprovalWithdrawnParams,
  AutofixEventParams,
  PullRequestsChangedParams,
  ScheduleEventParams,
  SessionSummary,
} from "@imperium/protocol";

import type { ComputerView } from "../bridge/native.ts";

/** A request waiting for an answer; `closed` says why it no longer does. */
export type ApprovalItem = ApprovalInfo & { closed?: string };

export type ActivityItem = { key: number; at: number; text: string };

export type ComputerState = {
  view: ComputerView;
  approvals: ApprovalItem[];
  /** Requests announced since the list was last asked for, which the answer may not hold yet. */
  announced: number[];
  /** `null` until the computer has listed them. */
  sessions: SessionSummary[] | null;
  /** Newest first. */
  activity: ActivityItem[];
  /** Why the last listing failed. */
  failure: string | null;
};

export type PhoneState = {
  /** `null` until the native side has listed them; in the order they were paired. */
  computers: ComputerState[] | null;
  selected: string | null;
};

export type PhoneAction =
  | { type: "listed"; views: ComputerView[] }
  | { type: "paired"; view: ComputerView }
  | { type: "status"; view: ComputerView }
  | { type: "forgotten"; computer: string }
  | { type: "selected"; computer: string }
  | { type: "loading"; computer: string }
  | { type: "loaded"; computer: string; approvals: ApprovalInfo[]; sessions: SessionSummary[] }
  | { type: "load_failed"; computer: string; message: string }
  | { type: "answered"; computer: string; approval: number; found: boolean }
  | { type: "dismissed"; computer: string; approval: number }
  | { type: "notified"; computer: string; method: string; params: unknown; at: number };

export const INITIAL: PhoneState = { computers: null, selected: null };

const ACTIVITY_LIMIT = 50;

const fresh = (view: ComputerView): ComputerState => ({
  view,
  approvals: [],
  announced: [],
  sessions: null,
  activity: [],
  failure: null,
});

/** The requests the user can still answer. */
export const waiting = (computer: ComputerState): ApprovalItem[] => computer.approvals.filter((approval) => approval.closed === undefined);

/** The computer the app shows. */
/**
 * The paired computer that runs a session `own` has handed away: the one listing the same lineage
 * (the session id, kept by a hand-over) as its own. `null` when none does, so nothing is guessed.
 */
export const runsOn = (computers: ComputerState[], own: string, session: SessionSummary): ComputerState | null =>
  session.away
    ? (computers.find(
        (computer) => computer.view.id !== own && computer.sessions?.some((other) => other.session_id === session.session_id && !other.away),
      ) ?? null)
    : null;

export const selectedComputer = (state: PhoneState): ComputerState | null =>
  state.computers?.find(({ view }) => view.id === state.selected) ?? null;

const withActivity = (computer: ComputerState, text: string, at: number): ComputerState => {
  const key = (computer.activity[0]?.key ?? 0) + 1;
  return { ...computer, activity: [{ key, at, text }, ...computer.activity].slice(0, ACTIVITY_LIMIT) };
};

const closeApproval = (computer: ComputerState, id: number, closed: string): ComputerState => ({
  ...computer,
  approvals: computer.approvals.map((approval) => (approval.id === id ? { ...approval, closed } : approval)),
});

const withoutApproval = (computer: ComputerState, id: number): ComputerState => ({
  ...computer,
  approvals: computer.approvals.filter((approval) => approval.id !== id),
});

/** What a notification changes; one the app does not know changes nothing. */
function notified(computer: ComputerState, method: string, params: unknown, at: number): ComputerState {
  switch (method) {
    case "approval.requested": {
      const approval = params as ApprovalInfo;
      const rest = withoutApproval(computer, approval.id);
      const next = { ...rest, approvals: [...rest.approvals, approval], announced: [...rest.announced, approval.id] };
      return withActivity(next, `Approval needed: ${approval.summary}`, at);
    }
    case "approval.withdrawn": {
      const { id, reason } = params as ApprovalWithdrawnParams;
      return closeApproval(computer, id, `Withdrawn: ${reason}`);
    }
    case "schedule.event": {
      const { schedule_id, status, summary } = params as ScheduleEventParams;
      return status === "started" ? computer : withActivity(computer, `Schedule ${schedule_id} ${status}: ${summary}`, at);
    }
    case "autofix.event": {
      const { repo, pull_request, status } = params as AutofixEventParams;
      return withActivity(computer, `${repo}#${pull_request}: ${status.replaceAll("_", " ")}`, at);
    }
    case "pull_requests.changed": {
      const { status } = params as PullRequestsChangedParams;
      return status ? withActivity(computer, `${status.repo}#${status.number} is ${status.state}: ${status.title}`, at) : computer;
    }
    default:
      return computer;
  }
}

/** A computer numbers its requests from 1 on every start, so the number alone does not name one. */
const isSame = (a: ApprovalInfo, b: ApprovalInfo): boolean => a.id === b.id && a.requested_at === b.requested_at;

/** The list the computer gave, with what was announced or closed while it was on its way. */
function mergeApprovals(computer: ComputerState, listed: ApprovalInfo[]): ApprovalItem[] {
  const ids = new Set(listed.map(({ id }) => id));
  const kept = computer.approvals.filter(({ id, closed }) => !ids.has(id) && (closed !== undefined || computer.announced.includes(id)));
  return [...listed.map((approval) => computer.approvals.find((known) => isSame(known, approval)) ?? approval), ...kept];
}

const update = (state: PhoneState, id: string, change: (computer: ComputerState) => ComputerState): PhoneState => ({
  ...state,
  computers: state.computers?.map((computer) => (computer.view.id === id ? change(computer) : computer)) ?? null,
});

/** Adds the computer, or changes its view with `change`. */
const upsert = (state: PhoneState, view: ComputerView, change: (computer: ComputerState) => ComputerState): PhoneState =>
  state.computers?.some((computer) => computer.view.id === view.id)
    ? update(state, view.id, change)
    : { ...state, computers: [...(state.computers ?? []), fresh(view)] };

export function reducePhone(state: PhoneState, action: PhoneAction): PhoneState {
  switch (action.type) {
    case "listed": {
      // An event that overtook this answer is newer than it.
      const known = new Map((state.computers ?? []).map((computer) => [computer.view.id, computer]));
      const computers = action.views.map((view) => known.get(view.id) ?? fresh(view));
      const listed = new Set(action.views.map(({ id }) => id));
      const added = [...known.values()].filter(({ view }) => !listed.has(view.id));
      const all = [...computers, ...added];
      return { computers: all, selected: state.selected ?? all[0]?.view.id ?? null };
    }
    case "paired":
      // Its address or key may be new; where its link stands comes from the events.
      return {
        ...upsert(state, action.view, (computer) => ({ ...computer, view: { ...action.view, status: computer.view.status, message: computer.view.message } })),
        selected: action.view.id,
      };
    case "status": {
      // Every change of the link ends the connection its requests came over. The next one may reach
      // a restarted computer, where the same number is another request: none may be answered then.
      const next = upsert(state, action.view, (computer) => ({ ...computer, view: action.view, approvals: [], announced: [] }));
      return { ...next, selected: next.selected ?? action.view.id };
    }
    case "forgotten": {
      const computers = (state.computers ?? []).filter(({ view }) => view.id !== action.computer);
      const selected = state.selected === action.computer ? (computers[0]?.view.id ?? null) : state.selected;
      return { computers, selected };
    }
    case "selected":
      return { ...state, selected: action.computer };
    case "loading":
      return update(state, action.computer, (computer) => ({ ...computer, announced: [], failure: null }));
    case "loaded":
      return update(state, action.computer, (computer) => ({
        ...computer,
        approvals: mergeApprovals(computer, action.approvals),
        sessions: action.sessions,
      }));
    case "load_failed":
      return update(state, action.computer, (computer) => ({ ...computer, failure: action.message }));
    case "answered":
      return update(state, action.computer, (computer) =>
        action.found ? withoutApproval(computer, action.approval) : closeApproval(computer, action.approval, "Already answered"),
      );
    case "dismissed":
      return update(state, action.computer, (computer) => withoutApproval(computer, action.approval));
    case "notified":
      return update(state, action.computer, (computer) => notified(computer, action.method, action.params, action.at));
  }
}
