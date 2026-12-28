// "Waiting on you": the permissions, questions and plan reviews of every session, and requests
// from unattended work (schedules, auto-fix) waiting for the user's yes or no. One the
// daemon took back unanswered loses its buttons and shows why, until dismissed. A request of a
// session whose harness has tools of its own says what those can do, before the user answers.

import { describeOutcome } from "@imperium/client";
import { ApprovalCard, EmptyState } from "@imperium/ui";

import { toolEffectsScope } from "../components/ToolEffectsNote.tsx";
import type { BrowserSiteChoice, PermissionDecision, PermissionRule } from "@imperium/protocol";

import type { ApprovalItem } from "../sessions/approvals.ts";
import type { WaitingItem } from "../sessions/waiting.ts";
import { EntryView } from "./SessionEntries.tsx";
import type { ToolEffects } from "../sessions/toolEffects.ts";

export function ApprovalsPanel({
  approvals,
  items,
  onRespond,
  onDismiss,
  onOpenSession,
  onSessionRespond,
  onSessionAlwaysAllow,
  onSessionAnswer,
  effectsOf,
  toolEffectsOf,
}: {
  approvals: ApprovalItem[];
  items: WaitingItem[];
  onRespond: (id: number, approve: boolean) => void;
  onDismiss: (id: number) => void;
  onOpenSession: (sessionId: string) => void;
  onSessionRespond: (requestId: number, decision: PermissionDecision, siteChoice: BrowserSiteChoice | undefined, sessionId: string) => void;
  onSessionAlwaysAllow: (requestId: number, rule: PermissionRule, sessionId: string) => void;
  onSessionAnswer: (requestId: number, answers: string[], sessionId: string) => void;
  /** What the tools of the asking agent's harness can do; undefined for a request of no session, or when it runs none. */
  effectsOf?: (approval: ApprovalItem) => ToolEffects | undefined;
  toolEffectsOf?: (sessionId: string) => ToolEffects | undefined;
}) {
  const open = (sessionId: string, title: string) => (
    <button type="button" className="link" onClick={() => onOpenSession(sessionId)}>
      {title}
    </button>
  );
  const withdrawn = approvals.filter((approval) => approval.withdrawn !== undefined);
  if (items.length === 0 && withdrawn.length === 0) {
    return <EmptyState className="compact" title="Nothing is waiting on you" body="Permission requests, questions and approvals appear here." />;
  }
  return (
    <ul className="approvals">
      {items.map((item) => {
        if (item.kind === "approval") {
          const { approval } = item;
          // A question is answered in its session; here it can only be declined.
          if (approval.kind === "question") {
            const sessionId = approval.session_id;
            return (
              <li key={item.key} className="approval-card-item">
                {approval.agent_name && <span className="muted">{approval.agent_name}</span>}
                <span>{approval.summary}</span>
                {sessionId && open(sessionId, "Answer in the session")}
                <button type="button" className="ghost small" onClick={() => onRespond(approval.id, false)}>
                  Decline
                </button>
              </li>
            );
          }
          return (
            <ApprovalCard
              key={item.key}
              as="li"
              kind={approval.agent_name ? `${approval.kind} · ${approval.agent_name}` : approval.kind}
              summary={approval.summary}
              command={approval.text}
              scope={toolEffectsScope(effectsOf?.(approval))}
              onAllow={() => onRespond(approval.id, true)}
              onDeny={() => onRespond(approval.id, false)}
            />
          );
        }
        return (
          <li key={item.key} className="approval-card-item">
            {open(item.sessionId, item.title)}
            {item.kind === "plan" ? (
              <>
                <pre>{item.plan}</pre>
                <span className="muted">A plan waits for your review in its session.</span>
              </>
            ) : (
              <EntryView
                entry={item.entry}
                rendered={false}
                toolEffects={toolEffectsOf?.(item.sessionId)}
                onRespond={(requestId, decision, siteChoice) => onSessionRespond(requestId, decision, siteChoice, item.sessionId)}
                onAlwaysAllow={(requestId, rule) => onSessionAlwaysAllow(requestId, rule, item.sessionId)}
                onAnswer={(requestId, answers) => onSessionAnswer(requestId, answers, item.sessionId)}
              />
            )}
          </li>
        );
      })}
      {withdrawn.map((approval) => (
        <li key={approval.id} className="approval-card-item">
          <ApprovalCard
            kind={approval.kind}
            summary={approval.summary}
            command={approval.text}
            answered="closed"
            decisionText={describeOutcome({ decision: "withdrawn", withdrawnReason: approval.withdrawn })}
          />
          <button type="button" className="ghost small" onClick={() => onDismiss(approval.id)}>
            Dismiss
          </button>
        </li>
      ))}
    </ul>
  );
}
