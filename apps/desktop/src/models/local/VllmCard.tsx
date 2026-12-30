// The vLLM card of the Local models page (LocalOverview.tsx): whether vLLM, which serves Hugging
// Face model folders, is set up, setting it up and removing it. Both show what they would do and
// wait for a yes (vllm.ts).

import { Download } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { RuntimeVllmJob, RuntimeVllmPlan, RuntimeVllmResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Badge, Notice } from "@imperium/ui";
import { Spinner } from "../../components/LoadingState";
import { userCaller } from "../../daemon/userCall";
import { useDaemon } from "../../shared/DaemonControl";
import { ServerUnavailable } from "../../shared/ServerUnavailable";
import { sizeText } from "../localModels";
import { MODE_LABELS, lacksVllm, removalFlow, setupFlow, vllmView, withJob, type VllmCall, type VllmMode } from "./vllm";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

const userCall: VllmCall = <T,>(method: string, params: unknown) => userCaller.call<T>(method, params);

export function VllmCard({ client, onChanged }: { client: DaemonClient; onChanged?: () => void }) {
  const onServer = client.daemon?.server === true;
  const daemon = useDaemon(() => undefined, true, !onServer);
  const [status, setStatus] = useState<RuntimeVllmResult | null>(null);
  const [missing, setMissing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [plan, setPlan] = useState<RuntimeVllmPlan | null>(null);
  const [removal, setRemoval] = useState<string | null>(null);
  const [removed, setRemoved] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [setup] = useState(() => setupFlow(userCall));
  const [remove] = useState(() => removalFlow(userCall));
  // The mode last asked for, so Try again asks for the same one.
  const lastMode = useRef<VllmMode | null>(null);

  const refresh = () =>
    client.call<RuntimeVllmResult>("runtime.vllm_status", {}).then(setStatus, (failure) => {
      if (lacksVllm(failure)) setMissing(true);
      else setError(message(failure));
    });

  useEffect(() => {
    void refresh();
    const off = client.onNotification((notification) => {
      if (notification.method !== "runtime.vllm_progress") return;
      const job = notification.params as RuntimeVllmJob;
      setStatus((current) => (current ? withJob(current, job) : current));
      if (job.state !== "running") {
        void refresh();
        onChanged?.();
      }
    });
    return () => {
      off();
    };
    // Reading again follows the client; `refresh` is a fresh closure each render.
  }, [client]);

  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };
  const ask = (mode: VllmMode) =>
    run(async () => {
      lastMode.current = mode;
      setRemoval(null);
      remove.cancel();
      setRemoved(null);
      setPlan(await setup.ask(mode));
    });
  const approve = () =>
    run(async () => {
      setPlan(null);
      await setup.confirm();
      await refresh();
    });
  const askRemoval = () => run(async () => setRemoval(await remove.ask()));
  const approveRemoval = () =>
    run(async () => {
      setRemoval(null);
      setRemoved(await remove.confirm());
      await refresh();
      onChanged?.();
    });

  if (missing) return null;
  const view = status ? vllmView(status) : null;
  return (
    <section className="card runtime-card" aria-labelledby="vllm-title">
      <div className="section-head">
        <h3 id="vllm-title">vLLM (Hugging Face model folders)</h3>
        {view?.kind === "installed" && (
          <Badge tone={view.managed.present ? "ok" : "danger"}>{view.managed.present ? "set up" : "files missing"}</Badge>
        )}
      </div>
      {!view && !error && (
        <p className="muted setup-status" role="status">
          <Spinner /> Checking vLLM…
        </p>
      )}
      {onServer && view && (
        <ServerUnavailable>A server sets up and removes vLLM for no connection: its owner manages it there. Its state is shown here.</ServerUnavailable>
      )}
      {view?.kind === "unusable" && (
        <>
          <p>vLLM cannot be set up on this computer.</p>
          {view.reasons.map((reason) => (
            <p className="muted" key={reason}>
              {reason}
            </p>
          ))}
        </>
      )}
      {view?.kind === "offer" && (
        <>
          <p>vLLM is not set up. It serves Hugging Face model folders and needs an NVIDIA GPU.</p>
          {!onServer && !plan && (
            <div className="models-toolbar">
              {view.modes.map((mode) => (
                <button className="small" key={mode} onClick={() => void ask(mode)} disabled={busy}>
                  <Download aria-hidden="true" /> Download and set up {MODE_LABELS[mode]}
                </button>
              ))}
            </div>
          )}
        </>
      )}
      <p className="muted" role="status">
        {view?.kind === "running" ? view.step : ""}
      </p>
      {view?.kind === "running" && view.line && <pre className="runtime-output">{view.line}</pre>}
      {view?.kind === "failed" && (
        <>
          <Notice tone="danger">{`Setting up vLLM failed at: ${view.step}${view.error ? ` — ${view.error}` : ""}`}</Notice>
          {view.lines && <pre className="runtime-output">{view.lines}</pre>}
          {!onServer && !plan && view.modes.length > 0 && (
            <button
              className="small"
              onClick={() => void ask(lastMode.current && view.modes.includes(lastMode.current) ? lastMode.current : view.modes[0])}
              disabled={busy}
            >
              Try again
            </button>
          )}
        </>
      )}
      {view?.kind === "installed" && (
        <>
          <p>
            vLLM {view.managed.version} is set up {MODE_LABELS[view.managed.mode]}
            {view.managed.distro ? ` (${view.managed.distro})` : ""}
            {view.managed.size_bytes != null ? `, ${sizeText(view.managed.size_bytes)} on disk` : ""}.
          </p>
          {(view.managed.image ?? view.managed.path) && (
            <p className="runtime-path">
              <code>{view.managed.image ?? view.managed.path}</code>
            </p>
          )}
          {!view.managed.present && <Notice tone="warn">Its files are missing. Remove it, then set it up again.</Notice>}
          {!onServer && removal === null && (
            <button className="small" onClick={() => void askRemoval()} disabled={busy}>
              Remove…
            </button>
          )}
        </>
      )}
      {plan && (
        <div className="runtime-update" role="group" aria-label="Confirm vLLM setup">
          <p>
            Set up vLLM {plan.version} {MODE_LABELS[plan.mode]}?
          </p>
          <ul>
            {plan.lines.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
          <button className="primary small" onClick={() => void approve()} disabled={busy}>
            <Download aria-hidden="true" /> Download and set up
          </button>
          <button
            className="small"
            autoFocus
            onClick={() => {
              setup.cancel();
              setPlan(null);
            }}
          >
            Cancel
          </button>
        </div>
      )}
      {removal !== null && (
        <div className="runtime-update" role="group" aria-label="Confirm vLLM removal">
          <p>{removal}</p>
          <button className="small danger" onClick={() => void approveRemoval()} disabled={busy}>
            Remove vLLM
          </button>
          <button
            className="small"
            autoFocus
            onClick={() => {
              remove.cancel();
              setRemoval(null);
            }}
          >
            Cancel
          </button>
        </div>
      )}
      {removed && (
        <p className="muted" role="status">
          {removed}
        </p>
      )}
      {status?.restart_needed && view?.kind !== "running" && (
        <Notice
          tone="warn"
          title="Restart to apply"
          action={
            daemon?.status.can_start ? (
              <button className="primary" onClick={() => daemon.run("restart")} disabled={daemon.busy !== null}>
                Restart now
              </button>
            ) : undefined
          }
        >
          {daemon?.status.can_start
            ? "imperium-core uses the change once it restarts. If this window then says it is not connected, choose Retry."
            : "imperium-core uses the change once it restarts. Restart it from the desktop app or where it runs."}
        </Notice>
      )}
      {daemon?.error && <Notice tone="danger">{daemon.error}</Notice>}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}
