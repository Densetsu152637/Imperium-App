// The Approvals panel's list: requests waiting for an answer, and the ones the daemon took back
// unanswered (`approval.withdrawn`), which stay with their reason until dismissed.

import type { SessionState } from "@imperium/client";
import type { ApprovalInfo, ApprovalWithdrawnParams } from "@imperium/protocol";

import { waitingItems } from "./waiting.ts";

/** One row of the panel; `withdrawn` is why it was taken back, and unset while it waits. */
export type ApprovalItem = ApprovalInfo & { withdrawn?: string };

/** Marks the withdrawn request; an id that is not listed changes nothing. */
export const withdrawApproval = (all: readonly ApprovalItem[], { id, reason }: ApprovalWithdrawnParams): ApprovalItem[] =>
  all.map((approval) => (approval.id === id ? { ...approval, withdrawn: reason } : approval));

/** The requests the user can still answer. */
export const waitingApprovals = (all: readonly ApprovalItem[]): ApprovalItem[] => all.filter((approval) => approval.withdrawn === undefined);

/** `listed` keeps the panel on screen (a withdrawn card stays readable); only `waiting` asks for the user. */
export const approvalCounts = (
  all: readonly ApprovalItem[],
  sessions: Readonly<Record<string, SessionState>> = {},
): { listed: boolean; waiting: number } => {
  const waiting = waitingItems(sessions, all).length;
  return { listed: all.length > 0 || waiting > 0, waiting };
};
