// The first-run path to a usable model, shown while none is set up (the new-session composer and
// the model dialog's Local models page when nothing is set up): add a folder of models already on disk, download one
// from Hugging Face, or connect a hosted API endpoint. Nothing here needs a config file edit or a
// daemon restart. An action that cannot run yet says why in words under its button (docs/22: a
// disabled control shows its reason as visible text).

import { Cloud, Download, FolderPlus, type LucideIcon } from "lucide-react";
import { useId, useState, type FormEvent } from "react";

import type { LocalModelListResult, ModelAddEndpointResult } from "@imperium/protocol";

import { Field } from "../components/Field";
import { Notice } from "@imperium/ui";
import { Spinner } from "../components/LoadingState";
import type { DaemonClient } from "@imperium/client";
import { pickFolder } from "../daemon/connection";
import { wideningCaller } from "../daemon/userCall";

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** Why an action that needs the daemon, and maybe local models, cannot run now; null when it can. */
function blockedReason(connected: boolean, localOff: boolean): string | null {
  if (!connected) return "Imperium Core is not connected";
  return localOff ? "Turn on local models first" : null;
}

/** Why the folder picker is not offered on a server, and what to use instead. */
export const MODEL_FOLDER_ON_SERVER = "The folder picker shows this computer. Type the server's folder in Settings → Models → Model folders.";

/** Picks a folder and adds it to the model folders; resolves to the new listing, or null. */
export async function addModelFolder(client: DaemonClient): Promise<LocalModelListResult | null> {
  const path = await pickFolder("Add a model folder");
  if (!path) return null;
  // `models.folders` is the user's own setting.
  return wideningCaller(client).call<LocalModelListResult>("models.add_folder", { path });
}

export function ModelSetup({
  client,
  onChanged,
  onDownload,
  compact = false,
  localOff = false,
}: {
  client: DaemonClient | null;
  /** Called after a folder or endpoint was added, to refresh the model lists. */
  onChanged: () => void;
  /** Shows the Hugging Face download form. */
  onDownload: () => void;
  /** Leaves out the heading (when the surrounding panel already says it). */
  compact?: boolean;
  /** Local models are off (`models.local.enabled`): adding a folder or downloading waits for the switch. */
  localOff?: boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [endpointOpen, setEndpointOpen] = useState(false);

  const onServer = client?.daemon?.server === true;
  const addFolder = async () => {
    if (!client) return;
    setBusy(true);
    setError(null);
    setNote(null);
    try {
      const listing = await addModelFolder(client);
      if (listing) {
        const found = listing.models.length;
        setNote(
          found === 0
            ? "No models found in that folder yet — GGUF files and Hugging Face folders are recognised."
            : `Found ${found} model${found === 1 ? "" : "s"}. Pick one in Local models to test it and make it the default.`,
        );
        onChanged();
      }
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="model-setup" aria-labelledby={compact ? undefined : "model-setup-title"}>
      {!compact && (
        <>
          <h3 id="model-setup-title">Set up a model</h3>
          <p className="muted">Sessions need a model. Use models you already have, download one, or connect an API.</p>
        </>
      )}
      <div className="setup-actions">
        <SetupCard
          icon={FolderPlus}
          title="Add a model folder"
          body="GGUF files, LM Studio or Hugging Face cache folders on this computer"
          action="Add folder"
          onAction={addFolder}
          reason={blockedReason(client !== null, localOff) ?? (onServer ? MODEL_FOLDER_ON_SERVER : null) ?? (busy ? "A folder is being added" : null)}
        />
        <SetupCard
          icon={Download}
          title="Download from Hugging Face"
          body="Pick a quantisation that fits this machine"
          action="Download"
          onAction={onDownload}
          reason={blockedReason(client !== null, localOff)}
        />
        <SetupCard
          icon={Cloud}
          title="Connect an API endpoint"
          body="OpenRouter, OpenAI, a server on your network — anything OpenAI-compatible"
          action="Connect"
          onAction={() => setEndpointOpen((open) => !open)}
          expanded={endpointOpen}
          reason={blockedReason(client !== null, false)}
        />
      </div>
      {busy && (
        <p className="muted setup-status" role="status">
          <Spinner /> Scanning…
        </p>
      )}
      {note && (
        <p className="muted setup-status" role="status">
          {note}
        </p>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {endpointOpen && client && (
        <EndpointForm
          client={client}
          onAdded={(result) => {
            setEndpointOpen(false);
            setNote(
              result.default
                ? `Connected ${result.id}; new sessions use ${result.default}.`
                : `Connected ${result.id}. Use it as ${result.id}:<model>.`,
            );
            onChanged();
          }}
        />
      )}
    </section>
  );
}

/**
 * One of the three choices: an icon, what it does, and one large action. While the action cannot
 * run it is disabled and `reason` says why under it, as the button's description too.
 */
function SetupCard({
  icon: Icon,
  title,
  body,
  action,
  onAction,
  reason,
  expanded,
}: {
  icon: LucideIcon;
  title: string;
  body: string;
  /** The button's label. */
  action: string;
  onAction: () => void;
  /** Why the action cannot run now; null when it can. */
  reason: string | null;
  /** For an action that opens a form below the cards: whether it shows. */
  expanded?: boolean;
}) {
  const titleId = useId();
  const reasonId = useId();
  return (
    <div className="card setup-card" role="group" aria-labelledby={titleId}>
      <Icon className="setup-icon" aria-hidden="true" />
      <div className="setup-text">
        <strong id={titleId}>{title}</strong>
        <span className="muted">{body}</span>
      </div>
      <button
        type="button"
        className="setup-action"
        onClick={onAction}
        aria-expanded={expanded}
        disabled={reason !== null}
        aria-describedby={reason === null ? undefined : reasonId}
      >
        {action}
      </button>
      {reason !== null && (
        <span id={reasonId} className="setup-reason muted">
          {reason}
        </span>
      )}
    </div>
  );
}

function EndpointForm({ client, onAdded }: { client: DaemonClient; onAdded: (result: ModelAddEndpointResult) => void }) {
  const [id, setId] = useState("");
  const [baseUrl, setBaseUrl] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [model, setModel] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const missing = !id.trim() || !baseUrl.trim();
  const missingId = useId();
  const onServer = client.daemon?.server === true;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    setBusy(true);
    setError(null);
    try {
      // An endpoint (its URL and key, and maybe `models.default`) is the user's own to change.
      const result = await wideningCaller(client).call<ModelAddEndpointResult>("models.add_endpoint", {
        id: id.trim(),
        base_url: baseUrl.trim(),
        api_key: apiKey || null,
        model: model.trim() || null,
        make_default: model.trim() !== "",
      });
      setApiKey("");
      onAdded(result);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <form className="endpoint-form" onSubmit={submit} aria-label="Connect an API endpoint">
      <Field label="Name">
        <input value={id} placeholder="openrouter" spellCheck={false} onChange={(e) => setId(e.target.value)} required />
      </Field>
      <Field label="Base URL">
        <input
          value={baseUrl}
          placeholder="https://openrouter.ai/api/v1"
          spellCheck={false}
          onChange={(e) => setBaseUrl(e.target.value)}
          required
        />
      </Field>
      {onServer ? (
        <p className="muted">
          A server takes no key from here, so this connects an endpoint that needs none. Set up one with a key in the server's configuration
          file, with a Docker secret.
        </p>
      ) : (
        <Field label="API key">
          <input
            type="password"
            value={apiKey}
            placeholder="kept in the system keychain"
            autoComplete="off"
            onChange={(e) => setApiKey(e.target.value)}
          />
        </Field>
      )}
      <Field label="Model">
        <input value={model} placeholder="openai/gpt-4.1-mini (optional)" spellCheck={false} onChange={(e) => setModel(e.target.value)} />
      </Field>
      <p className="muted">With a model, it becomes the default for new sessions.</p>
      {error && <Notice tone="danger">{error}</Notice>}
      {missing && (
        <p className="muted" id={missingId}>
          Enter a name and a base URL to connect.
        </p>
      )}
      <button type="submit" className="primary" disabled={busy || missing} aria-describedby={missing ? missingId : undefined}>
        {busy ? "Connecting…" : "Connect"}
      </button>
    </form>
  );
}
