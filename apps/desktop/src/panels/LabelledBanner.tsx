// The banner of a conversation that holds secret data (spec 03 "When a conversation becomes
// labelled"): the three ways on. It shows no part of the secret; it only knows the event.

import { useState } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";

import { Notice } from "@imperium/ui";

import { withAttachedDaemon } from "../daemon/userCall";

export function LabelledBanner({
  sessionId,
  labelled,
  onBranch,
}: {
  sessionId: string;
  labelled: { before: number | null } | null | undefined;
  onBranch?: (eventIndex: number) => void;
}) {
  const [problem, setProblem] = useState<string | null>(null);
  const [asking, setAsking] = useState(false);
  if (!labelled) return null;
  const before = labelled.before;
  const declassify = async () => {
    setAsking(true);
    setProblem(null);
    try {
      const outcome = (await withAttachedDaemon(invoke)("declassify_conversation", { session: sessionId })) as { reason: string | null };
      setProblem(outcome.reason);
    } catch (error) {
      setProblem(String(error));
    } finally {
      setAsking(false);
    }
  };
  return (
    <Notice tone="warn" title="This conversation holds secret data, so hosted models are not given it">
      <p>Three ways on: switch to a local model in the model picker; declassify the conversation (installed desktop app only); or fork before the first labelled message.</p>
      {isTauri() && (
        <button type="button" className="ghost small" disabled={asking} onClick={() => void declassify()}>
          Declassify…
        </button>
      )}
      {onBranch && before !== null && (
        <button type="button" className="ghost small" onClick={() => onBranch(before)}>
          Fork before the first labelled message
        </button>
      )}
      {problem && <p role="alert">{problem}</p>}
    </Notice>
  );
}
