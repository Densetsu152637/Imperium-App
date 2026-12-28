// What a subagent sent to a pool worker would take from this computer, asked before anything is
// sent. Only the user answers: `pool.dispatch_decide` is made as the user's own call, a secret is
// granted only by ticking it here, and Cancel sends nothing.

import { useCallback, useEffect, useState } from "react";
import { escapeHidden } from "@imperium/client";
import type { PoolDispatchPreview, PoolDispatchPreviewResult } from "@imperium/protocol";

import { callAsUser, type Caller } from "../daemon/userCall";
import { usePoolWorkers } from "./usePool";
import { sizeText } from "./view";

const POLL_MS = 2000;

export function DispatchPreviews({ client, sessionId, busy }: { client: Caller | null; sessionId: string; busy: boolean }) {
  // Nothing is asked for unless a worker is paired and the session is at work.
  const asking = usePoolWorkers(busy ? client : null).length > 0;
  const [previews, setPreviews] = useState<PoolDispatchPreview[]>([]);

  const read = useCallback(async () => {
    if (!client) return;
    const result = await callAsUser<PoolDispatchPreviewResult>(client, "pool.dispatch_preview", { session_id: sessionId });
    setPreviews(result?.previews ?? []);
  }, [client, sessionId]);

  useEffect(() => {
    setPreviews([]);
    if (!asking) return;
    const poll = () => void read().catch(() => setPreviews([]));
    poll();
    const timer = window.setInterval(poll, POLL_MS);
    return () => window.clearInterval(timer);
  }, [asking, read]);

  if (!client) return null;
  return (
    <>
      {previews.map((preview) => (
        <Preview
          key={preview.id}
          preview={preview}
          decide={async (send, grants) => {
            await callAsUser(client, "pool.dispatch_decide", { session_id: sessionId, preview_id: preview.id, send, grants });
            setPreviews((all) => all.filter((each) => each.id !== preview.id));
          }}
        />
      ))}
    </>
  );
}

function Preview({ preview, decide }: { preview: PoolDispatchPreview; decide: (send: boolean, grants: string[]) => Promise<void> }) {
  const [granted, setGranted] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const answer = (send: boolean) => {
    setBusy(true);
    setError(null);
    decide(send, send ? granted : []).catch((failure: unknown) => {
      setError(failure instanceof Error ? failure.message : String(failure));
      setBusy(false);
    });
  };
  const sent = preview.sent ?? [];
  const leftOut = preview.left_out ?? [];
  const grantable = preview.grantable ?? [];
  return (
    <section className="approval-card-item" aria-label="Send to a pool worker" style={{ overflowWrap: "anywhere" }}>
      <p>
        Send to <strong>{escapeHidden(preview.worker)}</strong>? {sent.length} files, {sizeText(preview.bytes ?? 0)}.
      </p>
      <details>
        <summary>What is sent</summary>
        <ul>
          {sent.map((path) => (
            <li key={path}>{escapeHidden(path)}</li>
          ))}
        </ul>
      </details>
      {leftOut.length > 0 && (
        <details>
          <summary>{leftOut.length} left out</summary>
          <ul>
            {leftOut.map((each) => (
              <li key={each.path}>
                {escapeHidden(each.path)} <span className="muted">{escapeHidden(each.reason)}</span>
              </li>
            ))}
          </ul>
        </details>
      )}
      {grantable.length > 0 && (
        <fieldset>
          <legend>Secrets to give it</legend>
          {grantable.map((name) => (
            <label key={name}>
              <input
                type="checkbox"
                checked={granted.includes(name)}
                onChange={(event) => setGranted((all) => (event.target.checked ? [...all, name] : all.filter((each) => each !== name)))}
              />{" "}
              {escapeHidden(name)}
            </label>
          ))}
        </fieldset>
      )}
      {error && <p role="alert">{error}</p>}
      <button type="button" className="primary small" disabled={busy} onClick={() => answer(true)}>
        Send
      </button>{" "}
      <button type="button" className="ghost small" disabled={busy} onClick={() => answer(false)}>
        Cancel
      </button>
    </section>
  );
}
