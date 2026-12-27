import { ApprovalCard, EmptyState, Notice } from "@imperium/ui";
import { ShieldCheck } from "lucide-react";
import { useState } from "react";

import { describe } from "../bridge/errors.ts";
import type { ApprovalItem } from "../state/phone.ts";

/** When it was asked, in the phone's own time; the computer's text when that is not a time. */
function askedAt(requestedAt: string): string {
  const at = new Date(requestedAt);
  return Number.isNaN(at.getTime()) ? requestedAt : `Asked ${at.toLocaleString([], { dateStyle: "medium", timeStyle: "short" })}`;
}

/** What a phone may not do with a request (the computer refuses it), and what to do instead. */
function phoneLimit({ kind, computer_only }: ApprovalItem): { deny: boolean; note: string } | null {
  if (computer_only || kind === "builtin.setup") return { deny: false, note: "Answer this on the computer." };
  if (kind === "question") return { deny: true, note: "Answer it in its session. Here it can only be declined." };
  if (kind === "schedule") return { deny: true, note: "A schedule is approved on the computer. Here it can only be declined." };
  return null;
}

/** A number is used again after the computer restarts; the card of the earlier request is not. */
const cardKey = ({ id, requested_at }: ApprovalItem): string => `${id} ${requested_at}`;

export function Approvals({
  approvals,
  connected,
  onRespond,
  onDismiss,
}: {
  approvals: ApprovalItem[];
  /** Without a connection it is not known what waits. */
  connected: boolean;
  onRespond: (id: number, approve: boolean) => Promise<void>;
  onDismiss: (id: number) => void;
}) {
  const [failure, setFailure] = useState<string | null>(null);
  const respond = (id: number, approve: boolean) => {
    setFailure(null);
    onRespond(id, approve).catch((reason: unknown) => setFailure(describe(reason)));
  };
  return (
    <>
      {failure !== null && (
        <Notice tone="danger" title="The answer was not sent">
          {failure}
        </Notice>
      )}
      {approvals.length === 0 ? (
        <EmptyState
          icon={ShieldCheck}
          title={connected ? "Nothing to approve" : "Not connected"}
          body={connected ? "Requests that need your yes or no appear here." : "Requests appear here once this computer is connected."}
        />
      ) : (
        <ul className="list" aria-label="Requests">
          {approvals.map((approval) => {
            const limit = phoneLimit(approval);
            return approval.closed === undefined && limit ? (
              <ApprovalCard
                key={cardKey(approval)}
                as="li"
                kind={approval.kind}
                summary={approval.summary}
                command={approval.text}
                origin={askedAt(approval.requested_at)}
                scope={limit.note}
                onDeny={limit.deny ? () => respond(approval.id, false) : undefined}
              />
            ) : approval.closed === undefined ? (
              <ApprovalCard key={cardKey(approval)} approval={approval} origin={askedAt(approval.requested_at)} onRespond={respond} />
            ) : (
              <li key={cardKey(approval)} className="approval-card-item stack">
                <ApprovalCard kind={approval.kind} summary={approval.summary} command={approval.text} answered="closed" decisionText={approval.closed} />
                <button type="button" className="ghost small" onClick={() => onDismiss(approval.id)}>
                  Dismiss
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </>
  );
}
