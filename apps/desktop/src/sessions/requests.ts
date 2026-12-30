// The user's requests in a session, as the daemon keeps them (`session.requests`): what the line
// above the composer says, what a change sends, and where focus goes after a drop. Pure, so the
// rules are tested without a window (test/requests.test.ts).

import type { DaemonClient } from "@imperium/client";
import type {
  SessionRequest,
  SessionRequestListResult,
  SessionRequestUpdateParams,
  SessionSummary,
} from "@imperium/protocol";

import { turnCallerFor, wideningCaller, type Caller } from "../daemon/userCall.ts";

/** A change the user makes to the session's requests. */
export type RequestChange =
  | { action: "add"; words: string }
  | { action: "edit"; id: string; words: string }
  | { action: "done" | "drop" | "reopen"; id: string };

/** The requests shown: a dropped one is gone for the user. */
export const shownRequests = (items: readonly SessionRequest[]): SessionRequest[] =>
  items.filter((item) => item.state !== "dropped");

/** How many requests are still open, for the session list; absent with none. */
export const openRequests = (items: readonly SessionRequest[]): number | undefined =>
  items.filter((item) => item.state === "new" || item.state === "active" || item.state === "waiting").length || undefined;

/** The line's words, or `null` when there is nothing to say: no request, or one that is done. */
export function requestSummary(items: readonly SessionRequest[]): string | null {
  const shown = shownRequests(items);
  const done = shown.filter((item) => item.state === "done").length;
  if (shown.length === 0 || (shown.length === 1 && done === 1)) return null;
  return `Requests ${done} of ${shown.length} done`;
}

/** A request's state in words, with the next step, reason or result. */
export function requestState(item: SessionRequest): string {
  const words = { new: "Open", active: "In progress", waiting: "Waiting", done: "Done", dropped: "Dropped" }[item.state];
  return item.note ? `${words}: ${item.note}` : words;
}

/** The `session.request_update` call for a change. */
export const requestParams = (sessionId: string, change: RequestChange): SessionRequestUpdateParams => ({
  session_id: sessionId,
  ...change,
});

/**
 * Makes a change. It steers the agent like a message, so in a session that reaches further than a
 * plain one it goes on the app's own connection (`turnCallerFor`), which alone the daemon takes it
 * from there.
 */
export const changeRequest = (
  summary: Pick<SessionSummary, "reaches_further">,
  webview: Pick<DaemonClient, "call" | "daemon">,
  sessionId: string,
  change: RequestChange,
  own: Caller = wideningCaller(webview),
): Promise<SessionRequestListResult> =>
  turnCallerFor(summary, own, webview).call<SessionRequestListResult>(
    "session.request_update",
    requestParams(sessionId, change),
  );

/** What a screen reader hears once a change is made. */
export function requestAnnouncement(change: RequestChange, items: readonly SessionRequest[]): string {
  const words = "words" in change ? change.words : (items.find((item) => item.id === change.id)?.words ?? "");
  const what = { add: "Added", edit: "Changed", done: "Marked done", drop: "Dropped", reopen: "Reopened" }[change.action];
  return `${what}: ${words}`;
}

/** The request that takes focus when `id` is dropped: the next one, else the one before, else none. */
export function focusAfterDrop(items: readonly SessionRequest[], id: string): string | null {
  const shown = shownRequests(items);
  const at = shown.findIndex((item) => item.id === id);
  if (at < 0) return null;
  return (shown[at + 1] ?? shown[at - 1])?.id ?? null;
}
