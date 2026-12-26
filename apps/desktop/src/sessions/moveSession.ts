// Moving a session to another project, free of React so tests can run it (test/moveSession.test.ts).
// The session row's ⋯ menu offers "Move to project…" and a project row's "Move the open session
// here"; both open one dialog (panels/MoveSessionDialog.tsx). The daemon decides: it refuses a busy
// session with the reason, and when the new project allows more than the old one it moves nothing
// and says what, which the user agrees to before the second call (`session.move`).

import type { DaemonClient } from "@imperium/client";
import type { EnvironmentInfo, SessionMoveParams, SessionMoveResult, SessionSummary } from "@imperium/protocol";

import { callAsUser, type Bridge, type Caller } from "../daemon/userCall.ts";
import { refusalWords } from "./createWithProfile.ts";

/**
 * The project of sessions that belong to no environment, in the lists. The daemon records a session
 * moved out of every environment under the same id (imperium-protocol `UNSORTED_ENVIRONMENT`).
 */
export const UNSORTED = "unsorted";

/**
 * Whether the session was moved out of every project. It then has no rules of its own to add to, so
 * "Always allow …" is not offered in it: the daemon refuses the rule (`permissions.add_rule`).
 */
export const inNoProject = (summary: Pick<SessionSummary, "environment_id">): boolean => summary.environment_id === UNSORTED;

/** The move being asked about: the session, and the project it was opened from, if any. */
export type MoveAsk = { client: DaemonClient; sessionId: string; to: string | null };

/** A project the dialog offers. */
export type MoveTarget = { value: string; label: string; description?: string; disabled?: boolean };

/** Every project but the one the session is in, in the order given, "Unsorted" last. */
export function moveTargets(environments: EnvironmentInfo[], current: string): MoveTarget[] {
  const projects = environments.map((env): MoveTarget =>
    env.folders.length > 0 || env.builtin
      ? { value: env.id, label: env.name }
      : { value: env.id, label: env.name, description: "Add a folder to it first", disabled: true },
  );
  return [...projects, { value: UNSORTED, label: "Unsorted", description: "No project: the session keeps its folders" }].filter(({ value }) => value !== current);
}

/** Why the open session cannot be moved to `project` from its row, or null when it can be asked for. */
export function whyNotHere(open: { summary: Pick<SessionSummary, "persistent" | "archived">; project: string } | null, project: string): string | null {
  if (!open) return "No session is open";
  if (open.project === project) return "It is already here";
  if (open.summary.persistent) return "It is a project's agent";
  if (open.summary.archived) return "It is archived";
  return null;
}

/**
 * Puts the focus on a session's row when it has no place of its own: the row a move began in is
 * gone, so the dialog left it on the page or on the window's focus home (@imperium/ui focusHome.ts).
 */
export function focusRow(sessionId: string): void {
  const at = document.activeElement;
  if (at && at !== document.body && !at.hasAttribute("data-focus-home")) return;
  document.querySelector<HTMLElement>(`[data-session-row="${CSS.escape(sessionId)}"]`)?.focus();
}

/**
 * Asks the daemon to move a session, as the user. `accepted` holds the changes the user agreed to;
 * with one missing the daemon answers `moved: false` and names them all. Rejects with the daemon's
 * own words. `bridge` and `daemon` are the app's own unless a test stands in for them.
 */
export async function moveSession(
  client: Caller,
  sessionId: string,
  project: string,
  accepted: string[],
  bridge?: Bridge,
  daemon?: string | null,
): Promise<SessionMoveResult> {
  const params: SessionMoveParams = { session_id: sessionId, environment_id: project === UNSORTED ? null : project, accepted };
  try {
    return await callAsUser<SessionMoveResult>(client, "session.move", params, bridge, daemon);
  } catch (error) {
    throw new Error(refusalWords(error), { cause: error });
  }
}
