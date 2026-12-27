// The share, import and fork dialogs (see sharing.ts). Text from a session or a bundle is only
// ever drawn as plain text.

import { useEffect, useState } from "react";

import type { RedactionArtefact, RedactionSpan, SessionBundleResult, SessionImportResult } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { Dialog } from "../components/Dialog";
import { pickFile } from "../daemon/connection";
import { saveBytes } from "./exportSession";
import { SIGNATURE_WARNING } from "./signer";
import { bundleParams, fetchBundle, findings, NO_CHOICES, NO_GUARANTEE, toggle, type BundleChoices } from "./sharing";
import { BinaryList, CheckpointList, SpanList, TextList } from "./SharingLists";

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
export function ShareDialog({
  title,
  sessionId,
  remote,
  call,
  onClose,
}: {
  title: string;
  sessionId: string;
  /** The daemon is a server, so the bundle is written there and has to be fetched. */
  remote: boolean;
  call: Call;
  onClose: () => void;
}) {
  const { busy, error, run } = useCall();
  const [spans, setSpans] = useState<RedactionSpan[] | null>(null);
  const [artefacts, setArtefacts] = useState<RedactionArtefact[]>([]);
  const [tooShort, setTooShort] = useState<string[]>([]);
  const [choices, setChoices] = useState(NO_CHOICES);
  // Signing changes nothing that was previewed, so it asks for no new preview.
  const [sign, setSign] = useState(false);
  // The choices the daemon last previewed: only those can be bundled.
  const [previewed, setPreviewed] = useState<string | null>(null);
  const [made, setMade] = useState<SessionBundleResult["file"] | null>(null);
  const [saved, setSaved] = useState(false);
  const stale = previewed !== JSON.stringify(choices);

  const preview = (asked: BundleChoices) =>
    run(async () => {
      const { report } = await call<SessionBundleResult>("session.bundle", bundleParams(sessionId, asked, true));
      // A kept finding stays listed, so it can be unticked again.
      setSpans((old) => findings([...report.spans, ...(old ?? []).filter((span) => asked.keep.includes(span.id))]));
      setArtefacts(report.artefacts);
      setTooShort(report.too_short);
      setPreviewed(JSON.stringify(asked));
    });
  useEffect(() => preview(NO_CHOICES), []); // eslint-disable-line react-hooks/exhaustive-deps

  const choose = (next: BundleChoices) => {
    setChoices(next);
    preview(next);
  };
  const make = () =>
    run(async () => {
      const result = await call<SessionBundleResult>("session.bundle", bundleParams(sessionId, choices, false, sign));
      setMade(result.file ?? null);
    });
  const save = (file: NonNullable<SessionBundleResult["file"]>) =>
    run(async () => {
      if (await fetchBundle(call, file, (bytes) => saveBytes(file.name, bytes))) setSaved(true);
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
          {!made && stale && (
            <button type="button" className="ghost" disabled={busy} onClick={() => preview(choices)}>
              Preview again
            </button>
          )}
          {!made && (
            <button type="button" className="primary" disabled={busy || spans === null || stale} onClick={make}>
              Make bundle
            </button>
          )}
          {made && remote && !saved && (
            <button type="button" className="primary" disabled={busy} onClick={() => save(made)}>
              Save to this computer…
            </button>
          )}
        </>
      }
    >
      {made ? (
        <Notice>
          {saved ? (
            "Saved to this computer."
          ) : (
            <>
              Written to {made.path}{remote ? " on the server" : ""} ({Math.ceil(made.size / 1024)} KiB). It is deleted after a day.
            </>
          )}
        </Notice>
      ) : (
        <>
          <Notice tone="warn">{NO_GUARANTEE}</Notice>
          {tooShort.length > 0 && <p>Too short to search for, so they may still be in the text: {tooShort.join(", ")}</p>}
          <label>
            <input type="checkbox" disabled={busy} checked={choices.memory} onChange={() => choose({ ...choices, memory: !choices.memory })} /> Include
            added memory
          </label>
          <label>
            <input type="checkbox" disabled={busy} checked={choices.personal} onChange={() => choose({ ...choices, personal: !choices.personal })} />{" "}
            Include my name, computer name and email addresses
          </label>
          <label>
            <input type="checkbox" disabled={busy} checked={choices.checkpoints} onChange={() => choose({ ...choices, checkpoints: !choices.checkpoints })} />{" "}
            Include checkpoints
          </label>
          <label>
            <input type="checkbox" disabled={busy} checked={sign} onChange={() => setSign(!sign)} /> Sign with my key
          </label>
          {sign && <p className="muted">{SIGNATURE_WARNING}.</p>}
          {spans === null ? (
            <p className="muted">Looking through the session…</p>
          ) : (
            <>
              <SpanList spans={spans} keep={choices.keep} busy={busy} onKeep={(id) => choose({ ...choices, keep: toggle(choices.keep, id) })} />
              <TextList artefacts={artefacts} />
              <BinaryList
                artefacts={artefacts}
                chosen={choices.binary}
                busy={busy}
                onChoose={(name) => choose({ ...choices, binary: toggle(choices.binary, name) })}
              />
              <CheckpointList
                artefacts={artefacts}
                chosen={choices.binaryCheckpoints}
                busy={busy}
                onChoose={(number) =>
                  choose({
                    ...choices,
                    binaryCheckpoints: choices.binaryCheckpoints.includes(number)
                      ? choices.binaryCheckpoints.filter((other) => other !== number)
                      : [...choices.binaryCheckpoints, number],
                  })
                }
              />
            </>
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
          {done.notice && <Notice tone="warn">{done.notice}</Notice>}
        </>
      ) : (
        <p>
          A bundle is someone else&apos;s content. It is stored read-only and nothing in it runs. If it is signed, {SIGNATURE_WARNING}.
        </p>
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
  environments: { id: string; name: string; folders?: string[] }[];
  onFork: (environmentId: string, repositories: (string | null)[]) => Promise<void>;
  onClose: () => void;
}) {
  const { busy, error, run } = useCall();
  const [chosen, setChosen] = useState("");
  // The folder for each repository of the bundle's checkpoints, in the bundle's order.
  const [picks, setPicks] = useState<string[]>([]);
  const folders = environments.find((environment) => environment.id === chosen)?.folders ?? [];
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
                await onFork(chosen, folders.map((_, index) => picks[index] || null));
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
        <select
          value={chosen}
          onChange={(event) => {
            setChosen(event.target.value);
            setPicks([]);
          }}
        >
          <option value="">Choose…</option>
          {environments.map((environment) => (
            <option key={environment.id} value={environment.id}>
              {environment.name}
            </option>
          ))}
        </select>
      </label>
      {folders.length > 0 && <p>To rewind the fork to the bundle&apos;s checkpoints, choose where each of its repositories is.</p>}
      {folders.map((_, index) => (
        <label key={index}>
          Checkpoint repository {index + 1}{" "}
          <select
            value={picks[index] ?? ""}
            onChange={(event) => setPicks(folders.map((_, at) => (at === index ? event.target.value : (picks[at] ?? ""))))}
          >
            <option value="">Do not take</option>
            {folders.map((folder) => (
              <option key={folder} value={folder}>
                {folder}
              </option>
            ))}
          </select>
        </label>
      ))}
    </Dialog>
  );
}
