// The evidence view of the review pane: the checks, the screenshots (shown here only) and the
// pull request text they make, which the user can edit or leave out.

import type { DaemonClient } from "@imperium/client";
import type { AgentEvent, ReviewFile, SessionSubscribeResult } from "@imperium/protocol";
import { useEffect, useState } from "react";

import { evidenceText, screenshots, sessionChecks, withExpected } from "../../review/evidence";
import { lineCounts } from "../../review/review";

export function ReviewEvidence({
  client,
  sessionId,
  files,
  onText,
}: {
  client: DaemonClient;
  sessionId: string;
  files: ReviewFile[];
  /** The text to add to the pull request body; empty leaves it out. */
  onText: (text: string) => void;
}) {
  const [history, setHistory] = useState<AgentEvent[] | null>(null);
  const [edited, setEdited] = useState<string | null>(null);
  const [include, setInclude] = useState(true);
  const paths = files.map((file) => file.path);
  const changed = files.map((file) => ({ path: file.path, lines: lineCounts(file).added + lineCounts(file).removed }));
  const key = changed.map((file) => `${file.path}:${file.lines}`).join("\n");

  useEffect(() => {
    let current = true;
    client.call<SessionSubscribeResult>("session.subscribe", { session_id: sessionId }).then(
      (result) => current && setHistory(result.history),
      () => current && setHistory(null),
    );
    return () => {
      current = false;
    };
  }, [client, sessionId, key]);

  const shots = history ? screenshots(history, paths) : null;
  const text = history ? (edited ?? evidenceText(withExpected(sessionChecks(history), paths), changed)) : "";

  useEffect(() => onText(include ? text : ""), [include, text, onText]);

  if (!history) return null;
  return (
    <details className="review-evidence">
      <summary>Evidence for the pull request</summary>
      {shots &&
        (shots.first ? (
          <div>
            <img alt="First browser screenshot" src={`data:image/jpeg;base64,${shots.first}`} width="160" />
            <img alt="Last browser screenshot" src={`data:image/jpeg;base64,${shots.last}`} width="160" />
          </div>
        ) : (
          <p className="muted">Screenshots: not captured</p>
        ))}
      <label>
        <input type="checkbox" checked={include} onChange={(event) => setInclude(event.target.checked)} /> Add to the pull request
      </label>
      <textarea className="field" rows={8} value={text} disabled={!include} onChange={(event) => setEdited(event.target.value)} aria-label="Pull request evidence" />
    </details>
  );
}
