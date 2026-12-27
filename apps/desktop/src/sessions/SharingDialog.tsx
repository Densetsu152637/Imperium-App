// The share, import and fork dialogs (see sharing.ts). Text from a session or a bundle is only
// ever drawn as plain text.

import { useEffect, useState } from "react";

import type { RedactionSpan, SessionBundleResult, SessionImportResult } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { Dialog } from "../components/Dialog";
import { pickFile } from "../daemon/connection";
import { bundleParams, canKeep, findings, NO_GUARANTEE, toggleKeep } from "./sharing";

type Call = <Result>(method: string, params: unknown) => Promise<Result>;

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** One call at a time, with the daemon's refusal kept for the dialog. */
function useCall() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    work()
      .catch((failed: unknown) => setError(message(failed)))
      .finally(() => setBusy(false));
  };
  return { busy, error, run };
}

const refusal = (error: string | null) => (error ? <Notice tone="danger">{error}</Notice> : undefined);

/** The preview of what a bundle would replace, then the bundle. */
export function ShareDialog({ title, sessionId, call, onClose }: { title: string; sessionId: string; call: Call; onClose: () => void }) {
  const { busy, error, run } = useCall();
  const [spans, setSpans] = useState<RedactionSpan[] | null>(null);
  const [tooShort, setTooShort] = useState<string[]>([]);
  const [keep, setKeep] = useState<string[]>([]);
  // The choices the daemon last previewed: only those can be bundled.
  const [previewed, setPreviewed] = useState<string | null>(null);
  const [made, setMade] = useState<SessionBundleResult["file"] | null>(null);

  const preview = (kept: string[], first: boolean) =>
    run(async () => {
      const { report } = await call<SessionBundleResult>("session.bundle", bundleParams(sessionId, kept, true));
      if (first) {
        setSpans(findings(report.spans));
        setTooShort(report.too_short);
      }
      setPreviewed(JSON.stringify(kept));
    });
  useEffect(() => preview([], true), []); // eslint-disable-line react-hooks/exhaustive-deps

  const choose = (id: string) => {
    const next = toggleKeep(keep, id);
    setKeep(next);
    preview(next, false);
  };
  const make = () =>
    run(async () => {
      const result = await call<SessionBundleResult>("session.bundle", bundleParams(sessionId, keep, false));
      setMade(result.file ?? null);
    });

  return (
    <Dialog
      label="Share as bundle"
      title={`Share “${title}” as a bundle`}
      onClose={onClose}
      notice={refusal(error)}
      footer={
        <>
          <button type="button" className="ghost" onClick={onClose}>
            {made ? "Close" : "Cancel"}
          </button>
          {!made && previewed !== JSON.stringify(keep) && (
            <button type="button" className="ghost" disabled={busy} onClick={() => preview(keep, spans === null)}>
              Preview again
            </button>
          )}
          {!made && (
            <button type="button" className="primary" disabled={busy || spans === null || previewed !== JSON.stringify(keep)} onClick={make}>
              Make bundle
            </button>
          )}
        </>
      }
    >
      {made ? (
        <Notice>
          Written to {made.path} ({Math.ceil(made.size / 1024)} KiB). It is deleted after a day.
        </Notice>
      ) : (
        <>
          <Notice tone="warning">{NO_GUARANTEE}</Notice>
          {tooShort.length > 0 && <p>Too short to search for, so they may still be in the text: {tooShort.join(", ")}</p>}
          {spans === null ? (
            <p className="muted">Looking through the session…</p>
          ) : (
            <ul>
              {spans.map((span) => (
                <li key={span.id}>
                  {span.what} in {span.place}: <code>{span.before}</code>
                  <mark>{keep.includes(span.id) ? "kept" : "replaced"}</mark>
                  <code>{span.after}</code>
                  {canKeep(span) && (
                    <label>
                      <input type="checkbox" disabled={busy} checked={keep.includes(span.id)} onChange={() => choose(span.id)} /> Keep
                    </label>
                  )}
                </li>
              ))}
              {spans.length === 0 && <li>Nothing was found to replace.</li>}
            </ul>
          )}
        </>
      )}
    </Dialog>
  );
}

/** Picks a bundle and imports it, read-only. */
export function ImportDialog({ call, onClose }: { call: Call; onClose: () => void }) {
  const { busy, error, run } = useCall();
  const [done, setDone] = useState<SessionImportResult | null>(null);
  const choose = () =>
    run(async () => {
      const path = await pickFile("Choose a session bundle");
      if (path) setDone(await call<SessionImportResult>("session.import", { path, searchable: false }));
    });
  return (
    <Dialog
      label="Import session"
      title="Import a session bundle"
      onClose={onClose}
      notice={refusal(error)}
      footer={
        <>
          <button type="button" className="ghost" onClick={onClose}>
            {done ? "Close" : "Cancel"}
          </button>
          {!done && (
            <button type="button" className="primary" disabled={busy} onClick={choose}>
              Choose file…
            </button>
          )}
        </>
      }
    >
      {done ? (
        <>
          <Notice>Imported as a read-only session among the archived sessions.</Notice>
          {done.notice && <Notice tone="warning">{done.notice}</Notice>}
        </>
      ) : (
        <p>A bundle is someone else&apos;s content. It is stored read-only and nothing in it runs.</p>
      )}
    </Dialog>
  );
}

/** Picks the environment an imported session is forked into. */
export function ForkDialog({
  title,
  environments,
  onFork,
  onClose,
}: {
  title: string;
  environments: { id: string; name: string }[];
  onFork: (environmentId: string) => Promise<void>;
  onClose: () => void;
}) {
  const { busy, error, run } = useCall();
  const [chosen, setChosen] = useState("");
  return (
    <Dialog
      label="Fork imported session"
      title={`Fork “${title}”`}
      onClose={onClose}
      notice={refusal(error)}
      footer={
        <>
          <button type="button" className="ghost" onClick={onClose}>
            Cancel
          </button>
          <button
            type="button"
            className="primary"
            disabled={busy || !chosen}
            onClick={() =>
              run(async () => {
                await onFork(chosen);
                onClose();
              })
            }
          >
            Fork
          </button>
        </>
      }
    >
      <p>
        The conversation was written by someone else. The fork reads it as earlier conversation, with the folders, permissions and model of
        the environment you choose.
      </p>
      <label>
        Environment{" "}
        <select value={chosen} onChange={(event) => setChosen(event.target.value)}>
          <option value="">Choose…</option>
          {environments.map((environment) => (
            <option key={environment.id} value={environment.id}>
              {environment.name}
            </option>
          ))}
        </select>
      </label>
    </Dialog>
  );
}
