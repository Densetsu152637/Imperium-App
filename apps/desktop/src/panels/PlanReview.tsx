import { createContext, useContext, useState } from "react";
import type { Entry } from "@imperium/client";
import { TranscriptMarkdown } from "./FileLink.tsx";

export type ReviewPlan = (requestId: number, approved: boolean, plan?: string, comment?: string) => void;

/** Answers a plan review of the open session. Without a provider the plan is shown only. */
export const PlanReviewContext = createContext<ReviewPlan | null>(null);

/** A plan waiting for the user: approve it as written, approve an edited one, or refuse it. */
export function PlanReviewView({ entry }: { entry: Extract<Entry, { kind: "plan_review" }> }) {
  const review = useContext(PlanReviewContext);
  const [plan, setPlan] = useState(entry.plan);
  const [editing, setEditing] = useState(false);
  const [comment, setComment] = useState("");
  const note = comment.trim() || undefined;
  return (
    <section className="questions" aria-label="Plan to review">
      {editing && !entry.answered ? (
        <textarea className="field" aria-label="Edit the plan" rows={12} value={plan} onChange={(event) => setPlan(event.target.value)} />
      ) : (
        <TranscriptMarkdown>{plan}</TranscriptMarkdown>
      )}
      {entry.answered ? (
        <span className="muted">Review closed</span>
      ) : (
        <>
          <input className="field" aria-label="Comment on the plan" placeholder="What to change (optional)" value={comment} onChange={(event) => setComment(event.target.value)} />
          <span className="buttons">
            <button type="button" className="primary" disabled={!review || !plan.trim()} onClick={() => review?.(entry.requestId, true, plan === entry.plan ? undefined : plan, note)}>
              Approve plan
            </button>
            <button type="button" onClick={() => setEditing((on) => !on)}>
              {editing ? "Preview" : "Edit plan"}
            </button>
            <button type="button" disabled={!review} onClick={() => review?.(entry.requestId, false, undefined, note)}>
              Refuse
            </button>
          </span>
        </>
      )}
    </section>
  );
}
