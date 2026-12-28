// The llama.cpp runtime card of the Local models page (LocalOverview.tsx): which `llama-server` is
// used, its backend and whether it sees the GPU, updates, and how to change it.

import { Download, RefreshCw } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { RuntimeInstallJob, RuntimeStatusResult, RuntimeUpdateCheck, RuntimeUpdateJob } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Badge, Notice } from "@imperium/ui";
import { Select } from "../../components/Select";
import { Spinner } from "../../components/LoadingState";
import { Tooltip } from "../../components/Tooltip";
import { pickFile } from "../../daemon/connection";
import { userCaller } from "../../daemon/userCall";
import { ServerUnavailable } from "../../shared/ServerUnavailable";
import { downloadSummary, offersOf, sizeText, updateAvailable } from "../localModels";
import { runtimeBuildName } from "./overview";

const MIB = 1024 ** 2;

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/**
 * Downloads, a package manager's upgrade of your own llama-server, and the choice of llama-server
 * (a path, a build, or back to the installed runtime) go through the app's own connection to the
 * daemon (the `runtime_user_call` command, daemon/userCall.ts): the daemon answers them only to a
 * process of the user's own on its local socket, never to an agent's, a mod's, a phone's, or one
 * over TCP.
 */
const userCall = <T,>(method: "runtime.install" | "runtime.update" | "runtime.update_external" | "runtime.set_server", params: unknown): Promise<T> =>
  userCaller.call<T>(method, params);

/** How a found `llama-server` was installed, in words. */
const KIND_NAMES: Record<RuntimeStatusResult["install_kind"], string> = {
  managed: "Imperium's build",
  winget: "winget",
  scoop: "scoop",
  chocolatey: "Chocolatey",
  homebrew: "Homebrew",
  lmstudio: "LM Studio",
  folder: "a llama.cpp folder",
  other: "this computer",
};

/** Where the `llama-server` in use comes from, in words. */
function runtimeSource(status: RuntimeStatusResult): string {
  switch (status.source) {
    case "custom":
      return "Your llama-server";
    case "detected":
      return status.install_kind === "other" ? "Found on this computer" : `Found on this computer (${KIND_NAMES[status.install_kind]})`;
    default:
      return status.installed ? `Imperium's build: llama.cpp ${runtimeBuildName(status)} (${status.pack})` : "Not installed yet";
  }
}

/** Whether the GPU is visible, in words. */
function gpuVisible(status: RuntimeStatusResult): string {
  if (status.gpu_visible == null) return "unknown until a model loads";
  return status.gpu_visible ? "yes" : "no";
}

/** The `llama-server` path shown for a found candidate: its folder's last parts. */
function shortPath(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length > 4 ? `…/${parts.slice(-4).join("/")}` : path;
}

/**
 * The llama.cpp runtime: which `llama-server` is used (yours, one found on this computer, or
 * Imperium's build), its backend and whether it sees the GPU, updates, and how to change it.
 * Nothing is downloaded without a yes: a download or an update first shows its source and size
 * (the confirmation below), and only its button starts it; progress shows here. The daily check
 * for a newer release downloads nothing. `onChanged` runs once the server in use may have
 * changed, so the model listing follows.
 */
export function RuntimeCard({ client, onChanged }: { client: DaemonClient; onChanged?: () => void }) {
  const [status, setStatus] = useState<RuntimeStatusResult | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [install, setInstall] = useState<RuntimeInstallJob | null>(null);
  const [update, setUpdate] = useState<RuntimeUpdateJob | null>(null);
  const [candidate, setCandidate] = useState("");
  // A download waiting for the user's yes: what it is, shown with its source and size first.
  const [pending, setPending] = useState<"install" | "update" | "external" | null>(null);
  const [asking, setAsking] = useState(false);
  // The server last reported, so the model listing is refreshed when it changes.
  const usedRef = useRef<string | null>(null);

  const check = async (work?: () => Promise<RuntimeStatusResult>) => {
    setChecking(true);
    setError(null);
    try {
      const next = await (work ? work() : client.call<RuntimeStatusResult>("runtime.status"));
      const used = `${next.source}:${next.server_path}:${next.installed}`;
      if (usedRef.current !== null && usedRef.current !== used) onChanged?.();
      usedRef.current = used;
      setStatus(next);
      if (next.install) setInstall(next.install);
      if (next.update_job) setUpdate(next.update_job);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setChecking(false);
    }
  };

  useEffect(() => {
    // The daily check for a newer release (cached by the daemon; it downloads nothing), then the status.
    void client
      .call<RuntimeUpdateCheck>("runtime.check_update", { force: false })
      .catch(() => undefined)
      .then(() => check());
    const off = client.onNotification((notification) => {
      if (notification.method === "runtime.install_progress") {
        const job = notification.params as RuntimeInstallJob;
        setInstall(job);
        if (job.state !== "running") void check();
      } else if (notification.method === "runtime.update_progress") {
        const job = notification.params as RuntimeUpdateJob;
        setUpdate(job);
        if (job.state !== "running") void check();
      }
    });
    return () => {
      off();
    };
    // Checking again follows the client; `check` is a fresh closure each render.
  }, [client]);

  const useServer = (path: string | null) =>
    check(() => userCall<RuntimeStatusResult>("runtime.set_server", { path }));
  const choose = async () => {
    const path = await pickFile("Choose llama-server");
    if (path) await useServer(path);
  };
  // The release the user was shown and approved: the daemon installs exactly it, and refuses when
  // the latest has changed since.
  const startInstall = () => {
    const release = status?.update_check?.latest;
    if (!release) {
      setError("Read the latest llama.cpp release first (Check), so you can see what it downloads.");
      return;
    }
    userCall<RuntimeInstallJob>("runtime.install", { release }).then(setInstall, (failure) => setError(message(failure)));
  };
  // Imperium's build is preferred over a found one once installed; over your own only when
  // the custom path is cleared.
  const useOfficial = async () => {
    if (status?.source === "custom") await useServer(null);
    startInstall();
  };
  const startUpdate = () => {
    userCall<RuntimeUpdateJob>("runtime.update_external", {}).then(setUpdate, (failure) => setError(message(failure)));
  };
  // Shows what would be downloaded (reading the release first when its size is not known) and
  // waits for the yes.
  const ask = async (what: "install" | "update") => {
    setPending(what);
    if (status?.update_check?.bytes != null && status.update_check.latest != null) return;
    setAsking(true);
    try {
      await client.call<RuntimeUpdateCheck>("runtime.check_update", { force: true });
      await check();
    } catch (failure) {
      setError(message(failure));
      setPending(null);
    } finally {
      setAsking(false);
    }
  };
  const approve = async () => {
    const what = pending;
    setPending(null);
    if (what === "external") {
      startUpdate();
    } else if (what === "update") {
      const release = status?.update_check?.latest;
      if (!release) return;
      userCall<RuntimeInstallJob>("runtime.update", { release }).then(setInstall, (failure) => setError(message(failure)));
    } else if (what === "install") {
      await useOfficial();
    }
  };

  const onServer = client.daemon?.server === true;
  const ready = status?.runs && !status.problem;
  const installing = install?.state === "running";
  const updating = update?.state === "running";
  const percent = install && install.total_bytes > 0 ? Math.floor((install.done_bytes / install.total_bytes) * 100) : 0;
  const candidates = status?.candidates ?? [];
  const picked = candidates.includes(candidate) ? candidate : (candidates[0] ?? "");
  return (
    <section className={`card runtime-card${ready ? " ready" : status ? " attention" : ""}`} aria-labelledby="runtime-title">
      <div className="section-head">
        <h3 id="runtime-title">llama.cpp runtime</h3>
        {status && (
          <Badge tone={ready ? "ok" : "danger"}>{ready ? "ready" : status.runs ? "check" : "not ready"}</Badge>
        )}
        <Tooltip text="Run llama-server again to check">
          <button className="ghost small" onClick={() => void check()} disabled={checking}>
            <RefreshCw aria-hidden="true" /> Check
          </button>
        </Tooltip>
      </div>
      {!status && checking && (
        <p className="muted setup-status" role="status">
          <Spinner /> Checking llama-server…
        </p>
      )}
      {status && (
        <>
          <p className="runtime-path">
            {runtimeSource(status)}: <code title={status.server_path}>{status.server_path}</code>
          </p>
          <dl className="runtime-facts">
            <dt>Backend</dt>
            <dd>{status.backend}</dd>
            <dt>GPU visible</dt>
            <dd>{gpuVisible(status)}</dd>
            {status.build != null && (
              <>
                <dt>Build</dt>
                <dd>
                  b{status.build}
                  {status.pinned_build != null && status.build < status.pinned_build ? ` (Imperium uses b${status.pinned_build})` : ""}
                </dd>
              </>
            )}
          </dl>
          {status.installed && <p>{status.summary}</p>}
          {onServer && (
            <ServerUnavailable>A server installs, updates and chooses its llama-server for no connection: its owner manages it there. Its state is shown here.</ServerUnavailable>
          )}
          {!onServer && !status.installed && status.source === "pack" && (
            <p>
              No llama.cpp runtime yet. Imperium never downloads one without your approval: install the official build for this computer (
              {status.suggested_pack}), which shows its source and size first, or choose a llama-server you already have.
            </p>
          )}
          {(onServer ? [] : offersOf(status)).map((offer) => (
            <div className="runtime-update" key={offer.runtime}>
              <p>{offer.message}</p>
              {offer.runtime === "llamacpp" ? (
                <button className="primary small" onClick={() => void ask("install")} disabled={installing || asking || checking}>
                  <Download aria-hidden="true" /> Download llama.cpp{sizeText(offer.bytes) ? ` (${sizeText(offer.bytes)})` : ""}
                </button>
              ) : (
                <p className="muted">
                  Set it up with the vLLM card, or from a terminal with <code>{offer.command}</code>; both show what it needs and ask before downloading.
                </p>
              )}
            </div>
          ))}
          {!onServer && updateAvailable(status.update_check) && (
            <div className="runtime-update">
              <p className="update-warning">{updateAvailable(status.update_check)}</p>
              <button className="small" onClick={() => void ask("update")} disabled={installing || asking || checking}>
                <Download aria-hidden="true" /> Update to {status.update_check?.latest}
              </button>
            </div>
          )}
          {pending === "external" && status.update && (
            <div className="runtime-update" role="group" aria-label="Confirm update">
              <p>
                Run <code>{status.update.command}</code>?
              </p>
              <button className="primary small" onClick={() => void approve()} disabled={updating || checking}>
                <Download aria-hidden="true" /> Run the update
              </button>
              <button className="small" autoFocus onClick={() => setPending(null)}>
                Cancel
              </button>
            </div>
          )}
          {pending && pending !== "external" && (
            <div className="runtime-update" role="group" aria-label="Confirm download">
              <p>{downloadSummary(status.update_check)}</p>
              <button className="primary small" onClick={() => void approve()} disabled={asking || installing}>
                <Download aria-hidden="true" /> Download and install
              </button>
              <button className="small" onClick={() => setPending(null)}>
                Cancel
              </button>
            </div>
          )}
          {status.problem && status.installed && <Notice tone="warn">{status.problem}</Notice>}
          {!onServer && status.update && (
            <div className="runtime-update">
              <p className={status.update.action === "managed" ? "muted" : "update-warning"}>{status.update.message}</p>
              {status.update.action === "package_manager" && (
                <button className="small" onClick={() => setPending("external")} disabled={updating || checking} title={status.update.command ?? undefined}>
                  <Download aria-hidden="true" /> Update
                </button>
              )}
              {status.update.action === "use_managed" && (
                <button className="small" onClick={() => void ask("install")} disabled={installing || asking || checking}>
                  <Download aria-hidden="true" /> Use Imperium's build instead
                </button>
              )}
            </div>
          )}
          {!onServer && candidates.length > 0 && (
            <div className="runtime-candidates">
              <label htmlFor="runtime-candidate" className="muted">
                Use detected…
              </label>
              <Select
                id="runtime-candidate"
                value={picked}
                onChange={setCandidate}
                options={candidates.map((path) => ({ value: path, label: shortPath(path), description: path }))}
              />
              <button className="small" onClick={() => void useServer(picked)} disabled={checking || !picked}>
                Use this
              </button>
            </div>
          )}
          {!onServer && (
            <div className="models-toolbar">
              <button
                className={status.source === "pack" && !status.installed ? "primary small" : "small"}
                onClick={() => void ask("install")}
                disabled={installing || asking}
                title="Shows what it downloads from ggml-org/llama.cpp on GitHub (source and size) and asks before downloading"
              >
                <Download aria-hidden="true" /> {status.installed && status.source === "pack" ? "Reinstall" : "Install"} official build (
                {status.suggested_pack})
              </button>
              <button className="small" onClick={() => void choose()} disabled={checking}>
                Choose file…
              </button>
              {status.source === "custom" && (
                <button className="small" onClick={() => void useServer(null)} disabled={checking}>
                  Stop using my llama-server
                </button>
              )}
            </div>
          )}
        </>
      )}
      {install && (install.state === "running" || install.state === "failed") && (
        <div className="runtime-install">
          <progress max={100} value={percent} aria-label={`Installing ${install.pack}`} />
          {install.state === "failed" ? (
            <Notice tone="danger">{`Installing ${install.pack} failed — ${install.message ?? "no reason given"}`}</Notice>
          ) : (
            <p className="muted" role="status">
              {`Installing ${install.pack} — ${percent}%${install.total_bytes > 0 ? ` of ${(install.total_bytes / MIB).toFixed(0)} MiB` : ""}`}
            </p>
          )}
        </div>
      )}
      {install?.state === "done" && install.message && (
        <p className="muted" role="status">{`Installed ${install.pack}: ${install.message}`}</p>
      )}
      {update && (
        <div className="runtime-install">
          {update.state === "failed" ? (
            <Notice tone="danger">{`Updating llama.cpp failed (${update.command})`}</Notice>
          ) : (
            <p className="muted" role="status">
              {update.state === "running" ? `Updating llama.cpp: ${update.command}` : `Updated llama.cpp with ${update.command}`}
            </p>
          )}
          {update.output && <pre className="runtime-output">{update.output}</pre>}
        </div>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}
