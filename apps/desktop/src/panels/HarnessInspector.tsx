// The harness a session runs: its package's files (`harnesses.source`) and the replay of a
// recorded turn (`harnesses.replay`), both as plain text. Ratio reports no sites to the host, so
// there is no live position in the source.

import { useState } from "react";

import { escapeHidden, replayNotes, type DaemonClient } from "@imperium/client";
import type { HarnessesReplayResult, HarnessesSourceResult } from "@imperium/protocol";
import { Dialog } from "@imperium/ui";

import { callGated } from "../daemon/userCall";

/** The message for a call that failed: an older daemon or a turn with no tape included. */
const unavailable = (what: string, error: unknown) => `${what} is not available: ${error instanceof Error ? error.message : String(error)}`;

export function HarnessInspector({ sessionId, harness, client }: { sessionId: string; harness: string; client: DaemonClient }) {
  const [open, setOpen] = useState(false);
  const [source, setSource] = useState<HarnessesSourceResult | null>(null);
  const [turn, setTurn] = useState(1);
  const [replay, setReplay] = useState<HarnessesReplayResult | null>(null);
  const [step, setStep] = useState(0);
  const [problem, setProblem] = useState<string | null>(null);

  const show = () => {
    setOpen(true);
    setProblem(null);
    callGated<HarnessesSourceResult>(client, "harnesses.source", { harness }).then(setSource, (error: unknown) =>
      setProblem(unavailable("The harness's source", error)),
    );
  };
  const run = () => {
    setProblem(null);
    setReplay(null);
    setStep(0);
    callGated<HarnessesReplayResult>(client, "harnesses.replay", { session_id: sessionId, turn }).then(setReplay, (error: unknown) =>
      setProblem(unavailable(`A replay of turn ${turn}`, error)),
    );
  };

  return (
    <>
      <button type="button" className="ghost small" onClick={show}>
        Harness source and replay
      </button>
      {open && (
        <Dialog label="Harness" title={`Harness ${escapeHidden(harness)}`} onClose={() => setOpen(false)}>
          {problem && <p role="status">{problem}</p>}
          {source?.files.map((file) => (
            <details key={file.path}>
              <summary>{escapeHidden(file.path)}</summary>
              <pre className="approval-card-command" tabIndex={0}>
                {escapeHidden(file.text)}
              </pre>
            </details>
          ))}
          <p>
            <label>
              Recorded turn <input type="number" min={1} value={turn} onChange={(event) => setTurn(Math.max(1, Math.floor(Number(event.target.value)) || 1))} />
            </label>{" "}
            <button type="button" className="ghost small" onClick={run}>
              Replay
            </button>
          </p>
          {replay && (
            <section aria-label="Replay">
              {replayNotes(replay).map((note) => (
                <p key={note}>{note}</p>
              ))}
              {replay.events.length > 0 && (
                <>
                  <p>
                    <button type="button" className="ghost small" disabled={step === 0} onClick={() => setStep(step - 1)}>
                      Previous
                    </button>{" "}
                    Event {step + 1} of {replay.events.length}{" "}
                    <button type="button" className="ghost small" disabled={step >= replay.events.length - 1} onClick={() => setStep(step + 1)}>
                      Next
                    </button>
                  </p>
                  <pre className="approval-card-command">{escapeHidden(replay.events[step] ?? "")}</pre>
                </>
              )}
            </section>
          )}
        </Dialog>
      )}
    </>
  );
}
