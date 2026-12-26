// Settings → Web and browser: the search server Imperium runs on this computer (`web.search` =
// `local`). Nothing is downloaded without a yes: the card lists every download with its source,
// size and digest and the licence, and its button sends the commit it lists.

import { Download, RefreshCw } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import type { LocalSearchJob, LocalSearchOffer, LocalSearchStatusResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Badge, Notice, useConfirm } from "@imperium/ui";

import { Spinner } from "../components/LoadingState";
import { callAsUser } from "../daemon/userCall";
import { ServerUnavailable } from "../shared/ServerUnavailable";
import { DISCLOSURE, STATE_BADGES, approval, cardState, downloadMib, pausedEngines, pausedText, type LocalSearchChange } from "./localSearch";

/** How often a running install is asked how far it is. */
const POLL_MS = 1000;

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** `settings` changes whenever a search setting does, so the card follows them. */
export function LocalSearchCard({ client, settings }: { client: DaemonClient; settings: string }) {
  const [status, setStatus] = useState<LocalSearchStatusResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [question, confirm] = useConfirm();

  const load = useCallback(
    () =>
      client
        .call<LocalSearchStatusResult>("local_search.status", {})
        .then((next) => {
          setStatus(next);
          setError(null);
        })
        .catch((failure: unknown) => setError(message(failure))),
    [client],
  );
  useEffect(() => void load(), [load, settings]);

  const installing = status?.job?.state === "running";
  useEffect(() => {
    if (!installing) return;
    const timer = setInterval(() => void load(), POLL_MS);
    return () => clearInterval(timer);
  }, [installing, load]);

  /** Makes a change as the user, then shows what came of it. */
  const change = async (method: LocalSearchChange, params: { commit?: string }) => {
    setBusy(true);
    try {
      await callAsUser(client, method, params);
      await load();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };
  const remove = async () => {
    const yes = await confirm({
      title: "Remove local search?",
      body: "SearXNG is stopped and deleted from this computer. Your search settings stay as they are; you can install it again.",
      confirmLabel: "Remove",
    });
    if (yes) await change("local_search.remove", {});
  };

  const state = status && cardState(status);
  const badge = state && STATE_BADGES[state];
  const idle = !busy && !installing;
  const onServer = client.daemon?.server === true;
  return (
    <section className="card runtime-card" aria-labelledby="local-search-title">
      {question}
      <div className="section-head">
        <h3 id="local-search-title">Local search</h3>
        {badge && <Badge tone={badge.tone}>{badge.text}</Badge>}
        <button className="ghost small" onClick={() => void load()} disabled={busy}>
          <RefreshCw aria-hidden="true" /> Check
        </button>
      </div>
      {!status && !error && (
        <p className="muted" role="status">
          <Spinner /> Checking local search…
        </p>
      )}
      {status && (
        <>
          {onServer && <ServerUnavailable>A server installs, updates and removes local search for no connection. Its state is shown here.</ServerUnavailable>}
          {state === "unused" ? (
            <p>Local search is not installed, and your search provider is another one. To use it, choose local as the web search provider below; you then see what it downloads before anything is.</p>
          ) : (
            <p>{DISCLOSURE}</p>
          )}
          {status.commit !== null && <Installed status={status} />}
          {state === "failed" && status.commit !== null && (
            <>
              <Notice tone="danger" title="Local search stopped starting">
                It failed several times in a row, so it is not started again until you say so.
              </Notice>
              {!onServer && (
                <button className="small" disabled={!idle} onClick={() => void change("local_search.use", { commit: status.commit ?? "" })}>
                  Try again
                </button>
              )}
            </>
          )}
          {status.problem !== null && <Log label="What local search said last" text={status.problem} />}
          {pausedEngines(status).map((engine) => (
            <Notice key={engine.name} tone="warn">
              {pausedText(engine)}
            </Notice>
          ))}
          {status.job && status.job.state !== "done" && <Job job={status.job} />}
          {!onServer && status.offer && state !== "unused" && !installing && (
            <Offer
              offer={status.offer}
              update={status.commit !== null}
              licence={status.licence}
              source={status.source}
              disabled={!idle}
              onApprove={(offer) => {
                const { method, params } = approval(status, offer);
                void change(method, params);
              }}
            />
          )}
          {!onServer && status.commit !== null && (
            <div className="models-toolbar">
              <button className="small" disabled={!idle} onClick={() => void remove()}>
                Remove local search
              </button>
            </div>
          )}
        </>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}

/** What is installed: the commit, the licence and the engines that are on. */
function Installed({ status }: { status: LocalSearchStatusResult }) {
  const on = status.engines.filter((engine) => engine.enabled).map((engine) => engine.name);
  return (
    <dl className="runtime-facts">
      <dt>SearXNG</dt>
      <dd>
        <code>{status.commit}</code>
      </dd>
      <dt>Licence</dt>
      <dd>
        {status.licence}, source at {status.source}
      </dd>
      <dt>Engines</dt>
      <dd>{on.length > 0 ? on.join(", ") : "none"}</dd>
    </dl>
  );
}

/** The downloads waiting for the user's yes, and the button that gives it for exactly them. */
function Offer({
  offer,
  update,
  licence,
  source,
  disabled,
  onApprove,
}: {
  offer: LocalSearchOffer;
  update: boolean;
  licence: string;
  source: string;
  disabled: boolean;
  onApprove: (offer: LocalSearchOffer) => void;
}) {
  return (
    <div className="runtime-update" role="group" aria-label={update ? "Update local search" : "Install local search"}>
      <p>
        {update ? "An update is available. It" : "Installing it"} downloads SearXNG <code>{offer.commit}</code> (licence {licence}, source at {source}) and what it needs, about{" "}
        {downloadMib(offer)} MiB:
      </p>
      <ul>
        {offer.downloads.map((download) => (
          <li key={download.what}>
            {download.what}, from {download.from}, about {download.approx_mib} MiB
            {download.sha256 !== null && (
              <>
                , SHA-256 <code>{download.sha256}</code>
              </>
            )}
          </li>
        ))}
      </ul>
      <p className="muted">
        It goes in <code>{offer.destination}</code> and takes about {offer.disk_mib} MiB there.{update && " The one in use is kept to go back to."}
        {offer.ignored_environment.length > 0 && ` These environment variables are ignored: ${offer.ignored_environment.join(", ")}.`}
      </p>
      <button className="primary small" disabled={disabled} onClick={() => onApprove(offer)}>
        <Download aria-hidden="true" /> {update ? "Download and update" : "Download and install"}
      </button>
    </div>
  );
}

/** An install that runs, or the last one when it failed. */
function Job({ job }: { job: LocalSearchJob }) {
  const what = job.action === "update" ? "Updating" : "Installing";
  if (job.state === "failed")
    return (
      <>
        <Notice tone="danger" title={`${what} local search failed`}>
          {job.message ?? "No reason was given."}
        </Notice>
        {job.log.length > 0 && <Log label="The end of the install's output" text={job.log.join("\n")} />}
      </>
    );
  return (
    <div className="runtime-install">
      <progress aria-label={`${what} local search`} />
      <p className="muted" role="status">
        {what}: {job.step}…
      </p>
    </div>
  );
}

function Log({ label, text }: { label: string; text: string }) {
  return (
    <pre className="runtime-output" role="region" aria-label={label} tabIndex={0}>
      {text}
    </pre>
  );
}
