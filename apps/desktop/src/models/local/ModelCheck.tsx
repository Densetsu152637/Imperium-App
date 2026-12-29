// A model's checks on its Local models row (`models.check`). Opening them reads the file's header
// and the planned placement, which load nothing; the smoke test runs only on its button, and
// asks before a loaded model is unloaded for it.
import { errorMessage } from "../../shared/errorMessage.ts";
import type { DaemonClient } from "@imperium/client";
import type { ModelsCheckResult } from "@imperium/protocol";
import { useState } from "react";
import { Tooltip } from "@imperium/ui";

import { Spinner } from "../../components/LoadingState";
import { callGated } from "../../daemon/userCall";
import { hasModelChecks, headerText, previewText, savedSmoke, smokeText } from "./check";

type Props = {
  client: DaemonClient | null;
  id: string;
  name: string;
  /** Only llama.cpp GGUF models are checked. */
  supported: boolean;
  /** The model cannot be loaded now: local models or the model are off, or it has a problem. */
  blocked: boolean;
};

export function ModelCheck({ client, id, name, supported, blocked }: Props) {
  const [open, setOpen] = useState(false);
  const [header, setHeader] = useState<ModelsCheckResult | null>(null);
  const [preview, setPreview] = useState<ModelsCheckResult | null>(null);
  const [smoke, setSmoke] = useState<ModelsCheckResult | null>(null);
  const [running, setRunning] = useState(false);
  const [evicts, setEvicts] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  if (!client || !hasModelChecks(client.daemon?.protocol)) return null;
  if (!supported) return <span className="model-tune muted">Checks: not checked (llama.cpp GGUF models only)</span>;

  const fail = (failure: unknown) => setError(errorMessage(failure));
  const toggle = () => {
    setOpen(!open);
    setEvicts(null);
    if (open) return;
    setError(null);
    client.call<ModelsCheckResult>("models.check", { model: id, step: "header" }).then(setHeader, fail);
    client.call<ModelsCheckResult>("models.check", { model: id, step: "preview" }).then(setPreview, fail);
  };
  const run = (evict: boolean) => {
    setEvicts(null);
    setError(null);
    setRunning(true);
    callGated<ModelsCheckResult>(client, "models.check", { model: id, step: "smoke", evict })
      .then((result) => {
        if (result.state === "needs_eviction") setEvicts(result.evicts ?? "a loaded model");
        else setSmoke(result);
      }, fail)
      .finally(() => setRunning(false));
  };

  return (
    <span className="model-tune">
      <button className="ghost small" aria-expanded={open} aria-label={`Checks for ${name}`} onClick={toggle}>
        Checks
      </button>
      {open && (
        <>
          <span className="muted">File: {headerText(header)}</span>
          <span className="muted">Placement: {previewText(preview)}</span>
          <span className="muted" role="status">
            Smoke test: {running ? <><Spinner /> loading and calling one test tool…</> : smokeText(smoke ?? savedSmoke(preview, header))}
          </span>
          {evicts === null ? (
            <Tooltip text="Load it and try one tool call">
              <button className="small" disabled={running || blocked} onClick={() => run(false)}>
                Run smoke test
              </button>
            </Tooltip>
          ) : (
            <span role="group" aria-label={`Confirm unloading ${evicts}`}>
              <span>The test needs to unload {evicts}.</span>
              <button className="small" onClick={() => run(true)}>Unload and run</button>
              <button className="small" onClick={() => setEvicts(null)}>Cancel</button>
            </span>
          )}
          {error && <span className="muted" role="alert">{error}</span>}
        </>
      )}
    </span>
  );
}
