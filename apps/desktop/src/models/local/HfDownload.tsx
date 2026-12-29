// Downloading from Hugging Face on the Local models page (LocalOverview.tsx): a repository by
// name, its quantisation, and the progress of every download (started here, in the model browser,
// or from the CLI). The model browser (models/browser) is where models are found and compared.

import { errorMessage as message } from "../../shared/errorMessage.ts";
import { Download, Search, X } from "lucide-react";
import { useEffect, useState, type FormEvent, type RefObject } from "react";
import type { DownloadJob, HfFilesResult, ModelDownloadsResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Badge, Notice } from "@imperium/ui";
import { callGated } from "../../daemon/userCall";
import { Select } from "../../components/Select";
import { Spinner } from "../../components/LoadingState";
import { shownJobs } from "../browser/browserModel";

const GIB = 1024 ** 3;

const gib = (bytes: number): string => `${(bytes / GIB).toFixed(1)} GiB`;

/** Whether a download would fit, in words: the hint never relies on colour. */
function fitHint(fit: HfFilesResult["variants"][number]["fit"]): string {
  switch (fit) {
    case "gpu":
      return "fits on GPU";
    case "gpu_experts_in_ram":
      return "fits on GPU with some experts in RAM";
    case "partial":
      return "fits split across GPU and RAM";
    case "cpu":
      return "fits in RAM (CPU)";
    case "none":
      return "does not fit";
  }
}

/** The "Download from Hugging Face" form and the progress of downloads. */
export function HfDownload({
  client,
  onDone,
  inputRef,
  off,
}: {
  client: DaemonClient | null;
  onDone: () => void;
  inputRef: RefObject<HTMLInputElement | null>;
  /** Local models are off: nothing downloads until they are turned on. */
  off: boolean;
}) {
  const [repo, setRepo] = useState("");
  const [files, setFiles] = useState<HfFilesResult | null>(null);
  const [variant, setVariant] = useState("");
  const [mmproj, setMmproj] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [jobs, setJobs] = useState<DownloadJob[]>([]);
  /** Finished downloads the user dismissed. */
  const [dismissed, setDismissed] = useState<ReadonlySet<string>>(new Set());
  const shown = shownJobs(jobs, dismissed);

  // Follow every download, including ones started elsewhere (the CLI, another window).
  useEffect(() => {
    if (!client) return;
    client.call<ModelDownloadsResult>("models.downloads").then(({ jobs }) => setJobs(jobs), () => {});
    const off = client.onNotification((notification) => {
      if (notification.method !== "models.download_progress") return;
      const job = notification.params as DownloadJob;
      setJobs((current) => {
        const index = current.findIndex((other) => other.job_id === job.job_id);
        return index < 0 ? [...current, job] : current.map((other, i) => (i === index ? job : other));
      });
      if (job.state === "done") onDone();
    });
    return () => {
      off();
    };
    // onDone is a fresh closure on every render; following the client is what matters.
  }, [client]);

  const list = async (event: FormEvent) => {
    event.preventDefault();
    if (!client || !repo.trim()) return;
    setBusy(true);
    setError(null);
    setFiles(null);
    try {
      const result = await client.call<HfFilesResult>("models.hf_files", { repo: repo.trim() });
      setFiles(result);
      setVariant(result.default ?? result.variants[0]?.name ?? "");
      setMmproj(false);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  const start = async () => {
    if (!client || !files || !variant) return;
    setBusy(true);
    setError(null);
    try {
      const job = await callGated<DownloadJob>(client, "models.download", {
        repo: files.repo,
        revision: files.revision,
        quant: variant,
        mmproj,
      });
      setJobs((current) => (current.some((other) => other.job_id === job.job_id) ? current : [...current, job]));
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  const cancel = (jobId: string) => {
    client?.call("models.download_cancel", { job_id: jobId }).catch((failure) => setError(message(failure)));
  };

  return (
    <section className="hf-download" aria-labelledby="hf-download-title">
      <h3 id="hf-download-title">Download from Hugging Face</h3>
      {off && <p className="muted">Local models are off, so nothing downloads. Turn them on above first.</p>}
      <form className="models-toolbar" onSubmit={list}>
        <label htmlFor="hf-repo" className="field-label">
          Repository
        </label>
        <input
          id="hf-repo"
          className="field"
          ref={inputRef}
          value={repo}
          placeholder="owner/name, e.g. Qwen/Qwen3-8B-GGUF"
          spellCheck={false}
          autoComplete="off"
          onChange={(event) => setRepo(event.target.value)}
        />
        <button type="submit" className="small" disabled={!client || off || busy || !repo.trim()}>
          <Search aria-hidden="true" /> List files
        </button>
      </form>
      {busy && (
        <p className="muted setup-status" role="status">
          <Spinner /> Working…
        </p>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {files && files.variants.length === 0 && <Notice tone="info">{files.repo} has no GGUF or safetensors weights to download.</Notice>}
      {files && files.variants.length > 0 && (
        <div className="models-toolbar">
          <label htmlFor="hf-variant" className="field-label">
            Quantisation
          </label>
          <Select
            id="hf-variant"
            value={variant}
            onChange={setVariant}
            options={files.variants.map((option) => ({
              value: option.name,
              label: option.name,
              description: `${gib(option.size_bytes)} · ${fitHint(option.fit)}`,
            }))}
          />
          {files.projectors.length > 0 && (
            <label className="check-label">
              <input type="checkbox" checked={mmproj} onChange={(event) => setMmproj(event.target.checked)} /> Include
              vision projector
            </label>
          )}
          <button className="primary small" onClick={start} disabled={off || busy || !variant}>
            <Download aria-hidden="true" /> Download
          </button>
        </div>
      )}
      {files && files.variants.length > 0 && <p className="muted">Saves to {files.download_dir}</p>}
      {shown.length > 0 && (
        <ul className="downloads" aria-label="Downloads">
          {shown.map((job) => (
            <DownloadRow
              key={job.job_id}
              job={job}
              onCancel={() => cancel(job.job_id)}
              onDismiss={() => setDismissed((all) => new Set(all).add(job.job_id))}
            />
          ))}
        </ul>
      )}
    </section>
  );
}

export function DownloadRow({ job, onCancel, onDismiss }: { job: DownloadJob; onCancel: () => void; onDismiss: () => void }) {
  const percent = job.total_bytes > 0 ? Math.floor((job.done_bytes / job.total_bytes) * 100) : 0;
  let status: string;
  switch (job.state) {
    case "running":
      status = `Downloading ${job.file ?? ""} — ${percent}% (${gib(job.done_bytes)} of ${gib(job.total_bytes)})`;
      break;
    case "done":
      status = `Done — use it as ${job.model}`;
      break;
    case "failed":
      status = `Failed — ${job.message ?? "no reason given"}`;
      break;
    case "cancelled":
      status = "Cancelled — downloading it again resumes";
      break;
  }
  const label = `${job.repo} ${job.variant}`;
  return (
    <li className={`download ${job.state}`}>
      <div className="download-head">
        <span>{label}</span>
        <Badge tone={job.state === "done" ? "ok" : job.state === "running" ? "accent" : job.state === "failed" ? "danger" : "neutral"}>
          {job.state}
        </Badge>
        {job.state === "running" && (
          <button className="small" onClick={onCancel} aria-label={`Cancel download of ${label}`}>
            <X aria-hidden="true" /> Cancel
          </button>
        )}
        {job.state !== "running" && (
          <button className="small" onClick={onDismiss} aria-label={`Dismiss ${label}`}>
            <X aria-hidden="true" /> Dismiss
          </button>
        )}
      </div>
      <progress max={100} value={job.state === "done" ? 100 : percent} aria-label={`${label} progress`} />
      {job.state === "failed" ? <Notice tone="danger">{status}</Notice> : <p className="muted">{status}</p>}
    </li>
  );
}
