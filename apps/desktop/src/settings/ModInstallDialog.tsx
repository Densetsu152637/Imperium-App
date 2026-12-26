// The install dialog of Settings → Mods (modInstall.ts has the flow): name a source, see what the
// daemon found there, then install it sandboxed or, for a mod that asks, trust it with the app's
// window, which the operating system confirms.

import { Fragment, useState } from "react";

import { Field } from "../components/Field";
import { Notice } from "@imperium/ui";
import { userCaller } from "../daemon/userCall";
import {
  TRUST_WARNING,
  inspectMod,
  installMod,
  installedSummary,
  previewFacts,
  type Caller,
  type ModPreview,
  type ModSource,
} from "./modInstall";

type Step =
  | { kind: "source" }
  | { kind: "inspecting" }
  | { kind: "preview"; preview: ModPreview; refused?: string }
  | { kind: "installing"; preview: ModPreview; trust: boolean }
  | { kind: "done"; summary: string };

export function ModInstallDialog({ client, onInstalled, onClose, server = false }: { client: Caller | null; server?: boolean; onInstalled: () => void; onClose: () => void }) {
  const [source, setSource] = useState<ModSource>({ source: "" });
  const [step, setStep] = useState<Step>({ kind: "source" });
  const [error, setError] = useState<string | null>(null);

  const inspect = async () => {
    if (!client) return setError("Connect to imperium-core first.");
    setError(null);
    setStep({ kind: "inspecting" });
    try {
      setStep({ kind: "preview", preview: await inspectMod(client, source) });
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
      setStep({ kind: "source" });
    }
  };

  const install = async (preview: ModPreview, trust: boolean) => {
    setError(null);
    setStep({ kind: "installing", preview, trust });
    const outcome = await installMod(server && client ? client : userCaller, source, preview, trust && !server);
    if (outcome.kind === "installed") {
      setStep({ kind: "done", summary: installedSummary(preview, outcome.result) });
      onInstalled();
    } else if (outcome.kind === "trust-refused") {
      setStep({ kind: "preview", preview, refused: outcome.reason });
    } else {
      setError(outcome.reason);
      setStep({ kind: "preview", preview });
    }
  };

  const busy = step.kind === "inspecting" || step.kind === "installing";
  const shown = step.kind === "preview" || step.kind === "installing" ? step.preview : null;

  return (
    <div className="mod-install" role="group" aria-label="Install a mod">
      {step.kind === "done" ? (
        <Notice tone="ok" action={<button onClick={onClose}>Done</button>}>
          {step.summary}
        </Notice>
      ) : (
        <>
          <Field label="Git URL or folder" hint="Nothing in it runs until you install it.">
            <input
              value={source.source}
              disabled={busy || !!shown}
              onChange={(event) => setSource({ ...source, source: event.target.value })}
              placeholder="https://example.com/my-mod.git"
            />
          </Field>
          <Field label="Branch, tag or commit (optional)">
            <input value={source.revision ?? ""} disabled={busy || !!shown} onChange={(event) => setSource({ ...source, revision: event.target.value })} />
          </Field>
          <Field label="Folder inside it (optional)">
            <input value={source.path ?? ""} disabled={busy || !!shown} onChange={(event) => setSource({ ...source, path: event.target.value })} />
          </Field>
          {!shown && (
            <div className="row-actions">
              <button className="primary" disabled={busy || !source.source.trim()} onClick={() => void inspect()}>
                {step.kind === "inspecting" ? "Inspecting…" : "Inspect"}
              </button>
              <button className="ghost" onClick={onClose}>
                Cancel
              </button>
            </div>
          )}
          {shown && (
            <>
              <dl className="mod-install-facts">
                {previewFacts(shown).map((fact) => (
                  <Fragment key={fact.label}>
                    <dt>{fact.label}</dt>
                    <dd className={fact.label === "Content" ? "mod-install-hash" : undefined}>{fact.value}</dd>
                  </Fragment>
                ))}
              </dl>
              {!server && shown.main_context && <Notice tone="warn">{TRUST_WARNING}</Notice>}
              {!server && step.kind === "preview" && step.refused && (
                <Notice tone="warn" title="Not trusted; nothing was installed">
                  {step.refused}
                </Notice>
              )}
              <div className="row-actions">
                <button className={shown.main_context ? "" : "primary"} disabled={busy} onClick={() => void install(shown, false)}>
                  {shown.installed ? "Update" : "Install"}
                  {shown.main_context ? " sandboxed" : ""}
                </button>
                {!server && shown.main_context && (
                  <button className="primary" disabled={busy} onClick={() => void install(shown, true)}>
                    Trust and install
                  </button>
                )}
                <button
                  className="ghost"
                  disabled={busy}
                  onClick={() => {
                    setStep({ kind: "source" });
                    setError(null);
                  }}
                >
                  Back
                </button>
              </div>
            </>
          )}
          {!server && step.kind === "installing" && step.trust && <p className="muted">Waiting for your operating system's confirmation…</p>}
        </>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </div>
  );
}
