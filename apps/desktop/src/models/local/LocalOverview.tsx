// The Local models page of the model configuration dialog (ModelConfigDialog.tsx), shown when it
// opens on its local tab with no model chosen: the global switch, the folders scanned (and the
// download folder) with Rescan, the models found with Make default / Test / Unload / Remove / Settings and
// their own switches, downloads from Hugging Face with their progress, and the llama.cpp runtime
// and whether it sees the GPU. With nothing set up it shows the first-run choices. Local models
// are off by default (`models.local.enabled`): until the switch is on everything stays listed,
// shown as off, and nothing downloads, installs or starts (models/localModels.ts). It replaced the
// Local models panel; the model browser (models/browser) is where models are found.

import { FlaskConical, FolderMinus, FolderPlus, PackageSearch, Power, RefreshCw, SlidersHorizontal, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";
import type { LocalModelListResult, LocalModelRow, ModelTestResult, ModelTuneCancelResult, ModelTuneStatusResult, TuneRun } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";

import { Badge, EmptyState, Notice } from "@imperium/ui";
import { IconButton } from "../../components/IconButton";
import { Spinner } from "../../components/LoadingState";
import { Switch } from "../../components/Switch";
import { Tooltip } from "../../components/Tooltip";
import { callGated, wideningCaller } from "../../daemon/userCall";
import { HiddenGroupRow, ModelMarkButtons } from "../../panels/ModelMarks";
import { localDescription, localSpec, memoryPlan } from "../../panels/ModelSelect";
import { MODEL_FOLDER_ON_SERVER, ModelSetup, addModelFolder } from "../../panels/ModelSetup";
import { prefersReducedMotion, useModelMarks } from "../../settings/settings";
import { HOUSE_MODELS, approxSize } from "../houseModels";
import { LOCAL_OFF_NOTE, localEnabled, offReason, rowIsOff, runRescan, setLocalEnabled, setModelEnabled, type Call, type RescanState } from "../localModels";
import { arrangeModels, markOf, type ModelMark } from "../modelPrefs";
import { HfDownload } from "./HfDownload";
import { ModelCheck } from "./ModelCheck";
import { PrincepsCard } from "./PrincepsCard";
import { DefaultBlockedRow, MakeDefault } from "./MakeDefault";
import { RuntimeCard } from "./RuntimeCard";
import { VllmCard } from "./VllmCard";
import { SpeechCard } from "./SpeechCard";
import { TuneState } from "./TuneState";
import {
  answerDefaultOffer,
  canRemove,
  defaultBlocked,
  defaultOffer,
  defaultOfferAnswered,
  downloadFolders,
  expertsNote,
  mergeTuneRun,
  flaggedClassifier,
  makeDefault,
  refusalsRemovedTitle,
  removeFolder,
  removeModel,
  removeQuestion,
  removedText,
  tuningOf,
  unloadModel,
  type FlaggedClassifier,
} from "./overview";

const GIB = 1024 ** 3;

const gib = (bytes: number): string => `${(bytes / GIB).toFixed(1)} GiB`;

/**
 * How the model runs, from the daemon's plan under its settings (live values while loaded):
 * layers on the GPU and the memory it takes, with a warning when layers would run on the CPU.
 */
function placement(row: LocalModelRow): string {
  if (row.problem) return "cannot run here";
  if (row.recovery) return "automatic loading paused";
  if (!row.loaded && row.placement === "none") return "too large for this machine";
  const clamped = row.pool_clamped ? " · KV pool cut to fit the GPU" : "";
  const plan = `${memoryPlan(row)}${expertsNote(row)}`;
  const split = !row.cpu_lane && row.layers != null && (row.gpu_layers ?? 0) > 0 && (row.gpu_layers ?? 0) < row.layers;
  const warning = split ? " · the rest of the layers run on the CPU" : "";
  if (row.loaded) {
    const queue = row.queued > 0 ? ` · ${row.queued} waiting` : "";
    const lane = row.cpu_lane ? "CPU lane · " : "";
    return `${lane}loaded · ${row.slots_in_use}/${row.slots} busy${queue} · ${plan}${warning}${clamped}`;
  }
  return `${row.cpu_lane ? "CPU lane · " : ""}${plan}${warning}${clamped}`;
}

/** A context length in words: 131072 → "128K". */
function context(tokens: number | null): string {
  if (!tokens) return "unknown";
  return tokens >= 1024 ? `${Math.round(tokens / 1024)}K` : String(tokens);
}

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** The client's `call`, as the pure helpers take it. */
const callOf =
  (client: DaemonClient): Call =>
  (method, params) =>
    client.call(method, params);

/** The user's own connection (`wideningCaller`), as the pure helpers take it: for the user's own settings and files. */
const asUser =
  (client: DaemonClient): Call =>
  (method, params) =>
    wideningCaller(client).call(method, params);

/**
 * `callOf`, except that a save of model settings (`models.set_config`, the user's own call) goes
 * through the user's own connection.
 */
const savingAsUser =
  (client: DaemonClient): Call =>
  <T,>(method: string, params?: unknown) =>
    method === "models.set_config" ? wideningCaller(client).call<T>(method, params) : client.call<T>(method, params);

export function LocalOverview({
  listing,
  onRefresh,
  onListing,
  client,
  onConfigure,
  onOpenBrowser,
  onModelSwitched,
}: {
  listing: LocalModelListResult | null;
  onRefresh: () => void;
  /** Takes the listing a rescan returned, so the app's other views follow it. */
  onListing?: (listing: LocalModelListResult) => void;
  client: DaemonClient | null;
  /** Shows one model's settings in the dialog. */
  onConfigure: (id: string) => void;
  /** Opens the model browser, to find more models. */
  onOpenBrowser?: () => void;
  /** A model's own switch was saved (by spec), so the dialog drops an unsaved switch of it. */
  onModelSwitched?: (spec: string) => void;
}) {
  const hfInput = useRef<HTMLInputElement>(null);
  const showDownload = () => {
    hfInput.current?.scrollIntoView({ behavior: prefersReducedMotion() ? "auto" : "smooth", block: "center" });
    hfInput.current?.focus();
  };
  const [rescan, setRescan] = useState<RescanState>({ kind: "idle" });
  const off = listing !== null && !localEnabled(listing);
  const browse = onOpenBrowser && (
    <button className="small" onClick={onOpenBrowser}>
      <PackageSearch aria-hidden="true" /> Find more models
    </button>
  );
  const download = <HfDownload client={client} onDone={onRefresh} inputRef={hfInput} off={off} />;
  const switchCard = listing && <LocalSwitchCard listing={listing} client={client} onChanged={onRefresh} />;
  if (!listing || !listing.enabled) {
    return (
      <div className="models local-models local-overview">
        {switchCard}
        <ModelSetup client={client} onChanged={onRefresh} onDownload={browse ? onOpenBrowser! : showDownload} localOff={off} />
        {download}
        {client && <RuntimeCard client={client} onChanged={onRefresh} />}
        {client && <VllmCard client={client} onChanged={onRefresh} />}
        {client && <SpeechCard client={client} />}
      </div>
    );
  }
  return (
    <div className="models local-models local-overview">
      {switchCard}
      <div className="models-toolbar local-models-toolbar">
        {rescan.kind === "scanning" && (
          <span className="muted rescan-status" role="status">
            <Spinner /> Scanning…
          </span>
        )}
        {rescan.kind === "done" && (
          <span className="muted rescan-status" role="status">
            {rescan.message}
          </span>
        )}
        <Tooltip text="Scan the model folders and the download folder again. Turns nothing on.">
          <button
            className="ghost small"
            disabled={!client || rescan.kind === "scanning"}
            onClick={() => client && void runRescan(callOf(client), setRescan, (next) => (onListing ? onListing(next) : onRefresh()))}
          >
            <RefreshCw aria-hidden="true" /> Rescan
          </button>
        </Tooltip>
        {browse}
      </div>
      {rescan.kind === "failed" && <Notice tone="danger">{rescan.message}</Notice>}
      {listing.default_notice && <Notice tone="warn">{listing.default_notice}</Notice>}
      <PrincepsCard client={client} onInstalled={onRefresh} />
      <FolderList listing={listing} client={client} onChanged={onRefresh} />
      <ModelTable listing={listing} client={client} onChanged={onRefresh} onConfigure={onConfigure} onSwitched={onModelSwitched} />
      {listing.skipped.length > 0 && (
        <details className="skipped">
          <summary className="muted">
            Left out {listing.skipped.length} item{listing.skipped.length === 1 ? "" : "s"} that are not usable chat models
          </summary>
          <ul>
            {listing.skipped.map((s) => (
              <li key={s.path}>
                <code title={s.path}>{s.path}</code> — {s.reason}
              </li>
            ))}
          </ul>
        </details>
      )}
      {download}
      {client && <RuntimeCard client={client} onChanged={onRefresh} />}
      {client && <VllmCard client={client} onChanged={onRefresh} />}
        {client && <SpeechCard client={client} />}
    </div>
  );
}

/** The folders scanned: `models.folders`, which can be added and taken out (the files stay), and the download folder. */
function FolderList({ listing, client, onChanged }: { listing: LocalModelListResult; client: DaemonClient | null; onChanged: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const downloads = downloadFolders(listing);
  const onServer = client?.daemon?.server === true;
  const run = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
      onChanged();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="local-folders" aria-labelledby="local-folders-title">
      <div className="section-head">
        <h3 id="local-folders-title">Model folders</h3>
        {!onServer && (
          <button className="ghost small" disabled={!client || busy} onClick={() => client && void run(() => addModelFolder(client))}>
            <FolderPlus aria-hidden="true" /> Add folder
          </button>
        )}
      </div>
      {onServer && <p className="muted">{MODEL_FOLDER_ON_SERVER}</p>}
      <ul className="local-folder-list">
        {listing.folders.map((folder) => (
          <li key={folder}>
            <code title={folder}>{folder}</code>
            {downloads.includes(folder) ? (
              <Badge>downloads</Badge>
            ) : (
              <IconButton
                size="sm"
                icon={FolderMinus}
                label={`Stop scanning ${folder}`}
                tooltip="Stop scanning this folder (its files stay)"
                disabled={!client || busy}
                onClick={() => client && void run(() => removeFolder(asUser(client), folder))}
              />
            )}
          </li>
        ))}
      </ul>
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}

/**
 * The global switch (`models.local.enabled`) and, while it is off, the note saying so and the
 * house-model choices (Emperor and Consul), which stay listed but off.
 */
function LocalSwitchCard({
  listing,
  client,
  onChanged,
}: {
  listing: LocalModelListResult;
  client: DaemonClient | null;
  onChanged: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const on = localEnabled(listing);
  const toggle = async (next: boolean) => {
    if (!client) return;
    setBusy(true);
    setError(null);
    try {
      // `models.local.enabled` is the user's own setting: made through `wideningCaller`.
      await setLocalEnabled(asUser(client), next);
      onChanged();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="card local-switch" aria-labelledby="local-switch-title">
      <div className="local-switch-row">
        <strong id="local-switch-title">Local models</strong>
        <Switch checked={on} onChange={(next) => void toggle(next)} label="Enabled: local models" disabled={!client || busy} />
      </div>
      {on ? (
        <p className="muted">On. Each model below has its own switch too; a model runs only when both are on.</p>
      ) : (
        <>
          <Notice tone="info">{LOCAL_OFF_NOTE}</Notice>
          <ul className="house-off" aria-label="House models">
            {HOUSE_MODELS.map((model) => (
              <li key={model.id}>
                <span>
                  <strong>{model.name}</strong> <span className="muted">· {approxSize(model.approxBytes)}</span>
                </span>
                <Badge className="off" title="Local models are off, so it is neither downloaded nor chosen">
                  off
                </Badge>
              </li>
            ))}
          </ul>
        </>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}

/** The tuned models and tuning runs, kept current, with the calls that start and stop a run. */
function useTuning(client: DaemonClient | null, onError: (error: string | null) => void) {
  const [status, setStatus] = useState<ModelTuneStatusResult | null>(null);
  const load = useCallback(() => {
    client?.call<ModelTuneStatusResult>("models.tune_status", {}).then(setStatus, (failure) => onError(message(failure)));
  }, [client, onError]);
  useEffect(() => {
    if (!client) return;
    load();
    // Follows runs started anywhere (the CLI, another window).
    return client.onNotification((notification) => {
      if (notification.method !== "models.tune_progress") return;
      const run = notification.params as TuneRun;
      setStatus((now) => now && { ...now, runs: mergeTuneRun(now.runs, run) });
      if (run.state !== "running") load();
    });
  }, [client, load]);
  const tune = (model: string) => {
    if (!client) return;
    onError(null);
    callGated<TuneRun>(client, "models.tune", { model }).then(
      (run) => setStatus((now) => now && { ...now, runs: mergeTuneRun(now.runs, run) }),
      (failure) => onError(message(failure)),
    );
  };
  const cancel = (runId: string) => {
    if (client) callGated<ModelTuneCancelResult>(client, "models.tune_cancel", { run_id: runId }).catch((failure) => onError(message(failure)));
  };
  return { status, tune, cancel };
}

/**
 * The models found, each with Make default, Test (load it and send a prompt), Unload
 * while loaded, Remove for a download, Settings, and the favourite and hide toggles: favourites
 * first, hidden models last in a collapsed group.
 */
type ModelTableProps = {
  listing: LocalModelListResult;
  client: DaemonClient | null;
  onChanged: () => void;
  onConfigure: (id: string) => void;
  onSwitched?: (spec: string) => void;
};

function useModelTableActions({ listing, client, onChanged }: ModelTableProps) {
  // Rows and their state are keyed by path: ids are file names, which two repositories can share.
  const [testing, setTesting] = useState<string | null>(null);
  const [results, setResults] = useState<Record<string, ModelTestResult | { error: string }>>({});
  const [error, setError] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [showHidden, setShowHidden] = useState(false);
  /** The model whose removal waits for a yes. */
  const [removing, setRemoving] = useState<string | null>(null);
  const [working, setWorking] = useState<string | null>(null);
  const { marks, toggle } = useModelMarks();
  const [offerAnswered, setOfferAnswered] = useState(() => defaultOfferAnswered(localStorage));
  const tuning = useTuning(client, setError);
  const [classifier, setClassifier] = useState<FlaggedClassifier>({ kind: "pending" });
  // Only a model without refusals needs the classifier setting; it is read again with each listing.
  const anyFlagged = listing.models.some((row) => row.refusals_removed);
  useEffect(() => {
    if (!client || !anyFlagged) return;
    let current = true;
    void flaggedClassifier(callOf(client)).then((next) => current && setClassifier(next));
    return () => {
      current = false;
    };
  }, [client, listing, anyFlagged]);

  const use = (row: LocalModelRow) => {
    setError(null);
    if (!client) return;
    // `models.default` is the user's own setting: the app's own connection.
    void makeDefault({ call: callOf(client), asUser: asUser(client) }, row, localSpec(row)).then((failure) =>
      failure === null ? onChanged() : setError(failure),
    );
  };
  const blocked = (row: LocalModelRow) => defaultBlocked(row, localSpec(row), offReason(listing, row), classifier);
  const candidate = defaultOffer(listing, offerAnswered);
  const offered = candidate && blocked(candidate) === null ? candidate : null;
  const answerOffer = () => {
    answerDefaultOffer(localStorage);
    setOfferAnswered(true);
  };
  const test = async (row: LocalModelRow) => {
    if (!client) return;
    setTesting(row.path);
    setResults((all) => {
      const { [row.path]: _, ...rest } = all;
      return rest;
    });
    try {
      const result = await callGated<ModelTestResult>(client, "models.test", { model: localSpec(row) });
      setResults((all) => ({ ...all, [row.path]: result }));
      onChanged();
    } catch (failure) {
      setResults((all) => ({ ...all, [row.path]: { error: message(failure) } }));
    } finally {
      setTesting(null);
    }
  };
  /** Unload, or Remove after its yes: one at a time, with the outcome said below the table. */
  const act = async (row: LocalModelRow, work: () => Promise<string | null>) => {
    setWorking(row.alias ?? row.id);
    setError(null);
    setNote(null);
    try {
      setNote(await work());
      onChanged();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setWorking(null);
    }
  };
  const unload = (row: LocalModelRow) => client && void act(row, () => unloadModel((_, params) => callGated(client, "models.unload", params), row).then(() => null));
  // Deleting the user's files: the app's own connection (`models.remove` answers only to it).
  const remove = (row: LocalModelRow) => {
    setRemoving(null);
    if (client) void act(row, () => removeModel(asUser(client), row).then(removedText));
  };
  return {
    testing, results, error, setError, note, showHidden, setShowHidden, removing,
    setRemoving, working, marks, toggle, tuning, blocked, offered, answerOffer,
    use, test, unload, remove,
  };
}

function ModelTable(props: ModelTableProps) {
  const { listing, client } = props;
  const table = useModelTableActions(props);
  const { marks, offered, use, answerOffer, working, note, error, showHidden, setShowHidden } = table;
  if (listing.models.length === 0) {
    return (
      <EmptyState
        title={`No models in ${listing.folders.join(", ")} yet`}
        body="GGUF files and Hugging Face folders are recognised."
      />
    );
  }
  const arranged = arrangeModels(listing.models, localSpec, marks);
  return (
    <>
      {offered && (
        <Notice
          tone="info"
          className="local-offer"
          action={
            <div className="local-offer-actions">
              <button
                className="small"
                disabled={!client}
                onClick={() => {
                  use(offered);
                  answerOffer();
                }}
              >
                Make default
              </button>
              <IconButton size="sm" icon={X} label="Not now" onClick={answerOffer} />
            </div>
          }
        >
          No default model is set. Use {offered.alias ?? offered.id} for new sessions?
        </Notice>
      )}
      <table className="table compact local-model-table" role="table">
        <thead role="rowgroup">
          <tr role="row">
            <th role="columnheader">Model</th>
            <th role="columnheader">Quant</th>
            <th role="columnheader">Size</th>
            <th role="columnheader">Context</th>
            <th role="columnheader">On this machine</th>
            <th role="columnheader">
              <span className="visually-hidden">Actions</span>
            </th>
          </tr>
        </thead>
        <tbody role="rowgroup">
          {[...arranged.favourites, ...arranged.normal].map((row) => <ModelTableRow key={row.path} row={row} hidden={false} table={table} props={props} />)}
          {arranged.hidden.length > 0 && (
            <HiddenGroupRow count={arranged.hidden.length} open={showHidden} colSpan={6} onToggle={() => setShowHidden((open) => !open)} />
          )}
          {showHidden && arranged.hidden.map((row) => <ModelTableRow key={row.path} row={row} hidden table={table} props={props} />)}
        </tbody>
      </table>
      {working && (
        <p className="muted" role="status">
          <Spinner /> Working on {working}…
        </p>
      )}
      {note && (
        <p className="muted" role="status">
          {note}
        </p>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </>
  );
}

function ModelTableRow({
  row,
  hidden,
  table,
  props,
}: {
  row: LocalModelRow;
  hidden: boolean;
  table: ReturnType<typeof useModelTableActions>;
  props: ModelTableProps;
}) {
  const { listing, client, onChanged, onSwitched, onConfigure } = props;
  const {
    testing, results, setError, removing, setRemoving, working, marks,
    toggle, tuning, blocked, use, test, unload, remove,
  } = table;
  const busyTuning = tuning.status?.runs.some((run) => run.state === "running") ?? false;
  const spec = localSpec(row);
  return (
    <ModelRows
      row={row}
      isDefault={listing.default_model === spec}
      blocked={blocked(row)}
      unusable={row.problem != null || rowIsOff(listing, row) || (row.placement === "none" && !row.loaded)}
      offReason={offReason(listing, row)}
      globalOff={!localEnabled(listing)}
      onSwitch={(on) => {
        setError(null);
        if (!client) return;
        setModelEnabled(savingAsUser(client), spec, on).then(
          () => {
            onSwitched?.(spec);
            onChanged();
          },
          (failure) => setError(message(failure)),
        );
      }}
      hidden={hidden}
      mark={markOf(marks, spec)}
      testing={testing === row.path}
      busy={testing !== null || working !== null}
      result={results[row.path]}
      removable={canRemove(listing, row)}
      confirmingRemove={removing === row.path}
      onUse={() => use(row)}
      onTest={() => void test(row)}
      onUnload={() => unload(row)}
      onRemove={() => setRemoving(row.path)}
      onConfirmRemove={() => remove(row)}
      onCancelRemove={() => setRemoving(null)}
      onSettings={() => onConfigure(row.id)}
      onMark={(mark) => toggle(spec, mark)}
      check={
        <ModelCheck
          client={client}
          id={row.id}
          name={row.alias ?? row.id}
          supported={row.runtime === "llamacpp"}
          blocked={!localEnabled(listing) || row.problem != null || rowIsOff(listing, row)}
        />
      }
      tune={
        row.runtime === "llamacpp" ? (
          <TuneState
            name={row.alias ?? row.id}
            {...tuningOf(tuning.status, row.id)}
            inUse={tuning.status?.in_use ?? true}
            disabled={!client || busyTuning || row.problem != null || row.recovery != null || rowIsOff(listing, row)}
            onTune={() => tuning.tune(row.id)}
            onCancel={tuning.cancel}
            onServer={client?.daemon?.server === true}
          />
        ) : null
      }
    />
  );
}

type ModelRowProps = {
  row: LocalModelRow;
  isDefault: boolean;
  /** Why it cannot be made the default, or null. */
  blocked: string | null;
  unusable: boolean;
  /** Why the model is off, or null when it is on. */
  offReason: string | null;
  /** Local models are off as a whole. */
  globalOff: boolean;
  /** The model's own "Enabled" switch. */
  onSwitch: (on: boolean) => void;
  /** In the collapsed "Hidden" group, drawn dimmed. */
  hidden: boolean;
  mark: ModelMark | null;
  onMark: (mark: ModelMark) => void;
  testing: boolean;
  busy: boolean;
  result: ModelTestResult | { error: string } | undefined;
  /** It was downloaded (it lies in the download folder) and is not loaded: Remove is offered. */
  removable: boolean;
  /** Remove was pressed: the question waits for a yes. */
  confirmingRemove: boolean;
  onUse: () => void;
  onTest: () => void;
  onUnload: () => void;
  onRemove: () => void;
  onConfirmRemove: () => void;
  onCancelRemove: () => void;
  onSettings: () => void;
  /** The tuning line, for a llama.cpp model. */
  tune: ReactNode;
  /** The model's checks. */
  check: ReactNode;
};

function ModelRows(props: ModelRowProps) {
  const { row, isDefault, blocked, unusable, offReason, hidden, tune, check } = props;
  const fit = `${placement(row)}${row.tokens_per_s != null ? ` · ${row.tokens_per_s.toFixed(1)} tok/s` : ""}`;
  const name = row.alias ?? row.id;
  const reasonId = useId();
  // A problem and a flag say why in a row of their own; an off model already carries its badge.
  const blockedRow = row.problem ?? row.recovery ?? (!isDefault && offReason === null ? blocked : null);
  return (
    <>
      <tr role="row" className={[unusable ? "unusable" : null, hidden ? "model-hidden" : null].filter(Boolean).join(" ") || undefined} title={row.path}>
        <td role="cell" className="model-name">
          <span className="model-id" title={row.alias ? row.id : undefined}>
            {name}
          </span>
          <span className="model-meta">
            {row.alias && <span className="muted">{row.id}</span>}
            {row.repo && <span className="muted">{row.repo}</span>}
            {row.runtime === "vllm" && <Badge>vLLM</Badge>}
            {row.runtime === "cursus" && <Badge>Cursus</Badge>}
            {row.mmproj && <Badge title={row.mmproj}>vision</Badge>}
            {isDefault && <Badge tone="ok">default</Badge>}
            {row.refusals_removed && (
              <Badge tone="warn" title={refusalsRemovedTitle(row.refusals_removed)}>
                refusals removed
              </Badge>
            )}
            {offReason !== null && (
              <Badge className="off" title={offReason}>
                off
              </Badge>
            )}
            <span className="muted spec-inline">
              {row.quantization ?? (row.runtime !== "llamacpp" ? "safetensors" : "?")} · {gib(row.size_bytes)} · {context(row.context_length)} context{row.context != null && row.context !== row.context_length ? ` · ${context(row.context)}/agent` : ""}
            </span>
            <span className="muted fit-inline">{fit}</span>
          </span>
          {tune}
          {check}
        </td>
        <td role="cell">{row.quantization ?? (row.runtime !== "llamacpp" ? "safetensors" : "?")}</td>
        <td role="cell">{gib(row.size_bytes)}</td>
        <td
          role="cell"
          title={
            row.context != null
              ? `Trained for ${context(row.context_length)} tokens; one agent may use up to ${context(row.context)}${row.context_auto ? " (auto: what fits in memory)" : ""}. The KV cache reserves ${context(row.pool_tokens)} now and grows on demand.`
              : undefined
          }
        >
          {context(row.context_length)}
          {row.context != null && row.context !== row.context_length && <span className="muted"> · {context(row.context)}/agent</span>}
        </td>
        <td role="cell" className="model-fit">
          <Badge tone={row.loaded ? "ok" : "neutral"} title={row.problem ?? row.recovery ?? `needs ${gib(row.required_bytes)}`}>
            {fit}
          </Badge>
        </td>
        <ModelRowActions {...props} name={name} reasonId={reasonId} ownReason={blockedRow === null} />
      </tr>
      <ModelRowNotes {...props} name={name} reasonId={reasonId} blockedRow={blockedRow} />
    </>
  );
}

function ModelRowActions({
  row, name, isDefault, blocked, reasonId, ownReason, onUse, onSwitch, busy,
  onUnload, onTest, unusable, globalOff, testing, onSettings, removable,
  onRemove, mark, onMark,
}: ModelRowProps & { name: string; reasonId: string; ownReason: boolean }) {
  return (
        <td role="cell" className="model-actions">
          <div className="model-actions-row">
          <span title={!isDefault && blocked === null ? `Use for new sessions: ${localDescription(row)}` : undefined}>
            <MakeDefault isDefault={isDefault} name={name} reason={blocked} reasonId={reasonId} ownReason={ownReason} onMake={onUse} />
          </span>
          <Switch checked={row.own_enabled} onChange={onSwitch} label={`Enabled: ${name}`} />
          {row.loaded ? (
            <button className="small" onClick={onUnload} disabled={busy} title="Stop its server and free the memory it holds">
              <Power aria-hidden="true" /> Unload
            </button>
          ) : (
            <button className="small" onClick={onTest} disabled={busy || unusable} title={globalOff ? "Turn on local models first" : "Load it and send one short prompt"}>
              <FlaskConical aria-hidden="true" /> {testing ? "Testing…" : "Test"}
            </button>
          )}
          <IconButton
            size="sm"
            icon={SlidersHorizontal}
            onClick={onSettings}
            label={`Settings for ${name}`}
            tooltip="Context, slots, GPU layers…"
          />
          {removable && (
            <IconButton size="sm" icon={Trash2} onClick={onRemove} disabled={busy} label={`Remove ${name}`} tooltip="Delete the downloaded files" />
          )}
          <ModelMarkButtons name={row.id} mark={mark} onToggle={onMark} />
          </div>
        </td>
  );
}

function ModelRowNotes({
  row, name, confirmingRemove, onConfirmRemove, onCancelRemove,
  blockedRow, reasonId, testing, result,
}: ModelRowProps & { name: string; reasonId: string; blockedRow: string | null }) {
  return (
    <>
      {confirmingRemove && (
        <tr role="row" className="model-note">
          <td role="cell" colSpan={6}>
            <div className="model-remove-confirm" role="group" aria-label={`Confirm removing ${name}`}>
              <span>{removeQuestion(row)}</span>
              <button className="small danger" onClick={onConfirmRemove}>
                <Trash2 aria-hidden="true" /> Delete files
              </button>
              <button className="small" onClick={onCancelRemove}>
                Cancel
              </button>
            </div>
          </td>
        </tr>
      )}
      {blockedRow !== null && <DefaultBlockedRow id={reasonId} reason={blockedRow} />}
      {testing && (
        <tr role="row" className="model-note">
          <td colSpan={6} className="muted" role="status">
            Loading {name} and sending a short prompt…
          </td>
        </tr>
      )}
      {result && (
        <tr role="row" className="model-note">
          <td role="cell" colSpan={6}>
            {"error" in result ? (
              <Notice tone="danger">Test failed — {result.error}</Notice>
            ) : result.ok ? (
              <span role="status">
                <strong>“{result.reply}”</strong>{" "}
                <span className="muted">
                  {result.completion_tokens} tokens in {result.seconds.toFixed(1)} s
                  {result.tokens_per_s != null ? ` · ${result.tokens_per_s.toFixed(1)} tok/s` : ""}
                  {result.load_seconds >= 1 ? ` · loaded in ${result.load_seconds.toFixed(0)} s` : ""}
                </span>
              </span>
            ) : (
              <Notice tone="danger">Test failed — {result.message ?? "no reason given"}</Notice>
            )}
          </td>
        </tr>
      )}
    </>
  );
}
