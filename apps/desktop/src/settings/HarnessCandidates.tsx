// The candidate changes models proposed to harness packages, with the evidence of each. What a
// model wrote is shown as plain text. All three calls are the user's own (`GATED_METHODS`).

import { useEffect, useId, useState } from "react";

import type {
  EnvironmentListResult,
  HarnessCandidate,
  HarnessCandidatesResult,
  HarnessEvaluateResult,
  HarnessEvidenceResult,
} from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { callGated } from "../daemon/userCall";
import { candidateState, scoreText } from "./harnessCandidates";

const message = (reason: unknown): string => (reason instanceof Error ? reason.message : String(reason));

function Candidate({ client, environment, candidate }: { client: DaemonClient; environment: string; candidate: HarnessCandidate }) {
  const [evidence, setEvidence] = useState<HarnessEvidenceResult | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const params = { environment_id: environment || undefined, candidate: candidate.id };
  const show = () => callGated<HarnessEvidenceResult>(client, "harnesses.evidence", params).then(setEvidence, (reason: unknown) => setNote(message(reason)));
  const evaluate = () =>
    callGated<HarnessEvaluateResult>(client, "harnesses.evaluate", params).then(
      (result) => setNote(result.message ?? (result.started ? "Evaluation started." : "Not started.")),
      (reason: unknown) => setNote(message(reason)),
    );
  return (
    <li>
      <p>
        <strong>{candidate.package}</strong> · {candidateState(candidate)}
      </p>
      <p>{candidate.hypothesis}</p>
      <button className="ghost" onClick={() => void show()} aria-label={`Show the evidence for ${candidate.id}`}>
        Evidence
      </button>
      <button className="ghost" onClick={() => void evaluate()} aria-label={`Evaluate ${candidate.id}`}>
        Evaluate
      </button>
      {note && <p role="status">{note}</p>}
      {evidence && (
        <>
          <p>Predicted: {evidence.candidate.predicted_effect}</p>
          <p>Baseline: {scoreText(evidence.baseline)}</p>
          <p>Candidate: {scoreText(evidence.result)}</p>
          <ul>
            {(evidence.behavior_diff ?? []).map((line, index) => (
              <li key={index}>{line}</li>
            ))}
            {(evidence.blocked ?? []).map((line, index) => (
              <li key={`blocked-${index}`}>Cannot be promoted: {line}</li>
            ))}
          </ul>
          <pre>{evidence.source_diff}</pre>
        </>
      )}
    </li>
  );
}

function CandidateList({ client, environment }: { client: DaemonClient; environment: string }) {
  const [candidates, setCandidates] = useState<HarnessCandidate[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    callGated<HarnessCandidatesResult>(client, "harnesses.candidates", { environment_id: environment || undefined }).then(
      (result) => live && setCandidates(result.candidates ?? []),
      (reason: unknown) => live && setError(message(reason)),
    );
    return () => {
      live = false;
    };
  }, [client, environment]);
  if (error) return <p role="alert">Could not list the candidates: {error}</p>;
  if (!candidates) return <p role="status">Loading…</p>;
  if (candidates.length === 0) return <p>No candidates.</p>;
  return (
    <ul>
      {candidates.map((candidate) => (
        <Candidate key={candidate.id} client={client} environment={environment} candidate={candidate} />
      ))}
    </ul>
  );
}

/** Nothing is asked of the daemon until the user opens the list. */
export function HarnessCandidates({ client }: { client: DaemonClient }) {
  const [open, setOpen] = useState(false);
  const [environment, setEnvironment] = useState("");
  const [environments, setEnvironments] = useState<EnvironmentListResult["environments"]>([]);
  const selectId = useId();
  useEffect(() => {
    if (!open) return;
    let live = true;
    client.call<EnvironmentListResult>("environments.list").then(
      (result) => live && setEnvironments(result.environments),
      () => live && setEnvironments([]),
    );
    return () => {
      live = false;
    };
  }, [client, open]);
  return (
    <section aria-label="Harness candidates">
      <button className="ghost" aria-expanded={open} onClick={() => setOpen(!open)}>
        Harness candidates
      </button>
      {open && (
        <>
          <label htmlFor={selectId}>Environment</label>
          <select id={selectId} value={environment} onChange={(event) => setEnvironment(event.target.value)}>
            <option value="">Sessions in no environment</option>
            {environments.map((entry) => (
              <option key={entry.id} value={entry.id}>
                {entry.name}
              </option>
            ))}
          </select>
          <CandidateList key={environment} client={client} environment={environment} />
        </>
      )}
    </section>
  );
}
