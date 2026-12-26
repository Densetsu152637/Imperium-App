// A session's mode (roadmap node MODE): chat runs the native loop, code runs a Ratio harness.
// The daemon reports it per session (`SessionSummary.mode`, protocol 0.120); an older daemon
// reports only the harness, from which it follows. Run its tests with `pnpm test`.

import type { SessionMode } from "@imperium/protocol";

export type { SessionMode };

/** The mode a session runs in: its reported mode, else its harness's (`native` is chat). */
export function sessionModeOf(summary: { mode?: SessionMode; harness?: { name: string } }): SessionMode {
  if (summary.mode) return summary.mode;
  return summary.harness && summary.harness.name !== "native" ? "code" : "chat";
}

/** The mode to send: none when the session is already in it. */
export function modeToSend(current: SessionMode, next: SessionMode): SessionMode | null {
  return next === current ? null : next;
}

/** Why the mode control cannot change now: a turn runs, the session is archived, or nothing. */
export function modeLockedHint(busy: boolean, archived: boolean, onServer = false): string | null {
  if (onServer) return "A server does not let a connection change a session's mode";
  if (archived) return "Resume the session to change its mode";
  if (busy) return "The mode can change when the turn ends";
  return null;
}
