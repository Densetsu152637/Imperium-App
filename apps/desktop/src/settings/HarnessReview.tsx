// The review of one candidate before a promotion: what behaves differently (instruction changes
// first, in red), the source diff as plain text, then the evidence. `Promote` asks the app's own
// Rust command, which shows the native confirmation; the webview cannot promote by itself. The
// kind (overlay, patch, thought) comes with the evidence, so a new kind needs no new view; a
// thought's text values are React text children, never Markdown, links or HTML.

import type { HarnessEvidenceResult } from "@imperium/protocol";
import { scoreText } from "./harnessCandidates";

export function HarnessReview({ evidence, onPromote }: { evidence: HarnessEvidenceResult; onPromote: () => void }) {
  const changes = evidence.behavior_diff ?? [];
  const blocked = evidence.blocked ?? [];
  return (
    <>
      <h4>What behaves differently ({evidence.candidate.kind})</h4>
      {evidence.instructions_changed && (
        <p role="alert" style={{ color: "var(--danger, #c00)" }}>
          Instruction text may change.
        </p>
      )}
      <ul>
        {changes.map((line, index) => (
          <li key={index}>{line}</li>
        ))}
      </ul>
      <h4>Source</h4>
      <pre>{evidence.source_diff}</pre>
      <h4>Evidence</h4>
      <p>Canary: {evidence.canary_passed ? "passed" : "failed or not run"}</p>
      <p>Predicted: {evidence.candidate.predicted_effect}</p>
      <p>Baseline: {scoreText(evidence.baseline)}</p>
      <p>Candidate: {scoreText(evidence.result)}</p>
      {blocked.map((line, index) => (
        <p key={index}>Cannot be promoted: {line}</p>
      ))}
      <button className="ghost" disabled={blocked.length > 0 || !evidence.digest} onClick={onPromote}>
        Promote
      </button>
    </>
  );
}
