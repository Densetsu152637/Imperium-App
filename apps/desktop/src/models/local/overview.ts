// The local-models overview of the model configuration dialog (LocalOverview.tsx): which folders
// are scanned and which one downloads go to, which models can be removed from disk, and the daemon
// calls of Remove and Unload, as pure functions over an injected `call` (test/localModelsDialog.test.ts).

import { errorMessage } from "../../shared/errorMessage.ts";
import type {
  ConfigDescribeResult,
  LocalModelListResult,
  LocalModelRow,
  ModelListResult,
  ModelRemoveResult,
  ModelTuneStatusResult,
  ModelUseResult,
  RuntimeStatusResult,
  TunedModel,
  TuneRun,
} from "@imperium/protocol";

/** Calls a daemon method; the app's `DaemonClient.call` (or `callAsUser`) fits. */
export type Call = <T>(method: string, params?: unknown) => Promise<T>;

/** A path compared without regard to slashes, a trailing slash, or (as on Windows) case. */
const norm = (path: string): string => path.replace(/\\/g, "/").replace(/\/+$/, "").toLowerCase();

/** The scanned folders that are not `models.folders`: the download folder. */
export function downloadFolders(listing: Pick<LocalModelListResult, "folders" | "configured_folders">): string[] {
  const configured = new Set(listing.configured_folders.map(norm));
  return listing.folders.filter((folder) => !configured.has(norm(folder)));
}

/**
 * Whether Remove is offered for a model: it lies in the download folder (the daemon removes only
 * what it downloaded, and refuses anything else with a reason) and is not loaded.
 */
export function canRemove(listing: Pick<LocalModelListResult, "folders" | "configured_folders">, row: Pick<LocalModelRow, "path" | "loaded">): boolean {
  if (row.loaded) return false;
  const path = norm(row.path);
  return downloadFolders(listing).some((folder) => path.startsWith(`${norm(folder)}/`));
}

/** What Remove asks before deleting: what goes and that it cannot be undone. */
export function removeQuestion(row: Pick<LocalModelRow, "id" | "alias" | "size_bytes">): string {
  return `Delete ${row.alias ?? row.id} (${(row.size_bytes / 1024 ** 3).toFixed(1)} GiB) from disk? This cannot be undone; downloading it again fetches it anew.`;
}

/**
 * Deletes a downloaded model's files (`models.remove`, the user's own call). The repository goes
 * with the id: ids are file names, so two repositories can share one, and the daemon refuses such
 * an id without it.
 */
export const removeModel = (call: Call, row: Pick<LocalModelRow, "id" | "repo">): Promise<ModelRemoveResult> =>
  call<ModelRemoveResult>("models.remove", row.repo ? { model: row.id, repo: row.repo } : { model: row.id });

/** What a removal did, in words. */
export const removedText = (result: Pick<ModelRemoveResult, "model" | "freed_bytes">): string =>
  `Removed ${result.model}, freeing ${(result.freed_bytes / 1024 ** 3).toFixed(1)} GiB.`;

/** Stops a loaded model's server (`models.unload`). */
export const unloadModel = (call: Call, row: Pick<LocalModelRow, "id">): Promise<unknown> => call("models.unload", { model: row.id });

/** Takes a folder out of `models.folders` (the user's own call); the files stay. */
export const removeFolder = (call: Call, path: string): Promise<LocalModelListResult> =>
  call<LocalModelListResult>("models.remove_folder", { path });

/**
 * The build of Imperium's llama.cpp by the number the server reports (`--version`), never the
 * pinned release's label.
 */
export const runtimeBuildName = (status: Pick<RuntimeStatusResult, "build">): string =>
  status.build != null ? `b${status.build}` : "(build unknown)";

/** What the "refusals removed" badge says when pointed at: why it is shown (`reason`) and what it means. */
export const refusalsRemovedTitle = (reason: string): string =>
  `This model's refusals look removed: ${reason}. It does not decide auto-mode permissions unless you allow it.`;

/** What the fit says of a mixture-of-experts model whose expert tensors stay in RAM (`--n-cpu-moe`); empty for any other. */
export const expertsNote = (row: Pick<LocalModelRow, "cpu_moe_layers" | "cpu_lane">): string => {
  const layers = row.cpu_moe_layers ?? 0;
  return layers > 0 && !row.cpu_lane ? ` · experts of ${layers} layer${layers === 1 ? "" : "s"} in RAM` : "";
};

/** Where an answer to the "make default" offer is remembered, so it is made only once. */
export const DEFAULT_OFFER_KEY = "imperium.local.defaultOffer";

export const defaultOfferAnswered = (store: Pick<Storage, "getItem">): boolean => store.getItem(DEFAULT_OFFER_KEY) !== null;

export const answerDefaultOffer = (store: Pick<Storage, "setItem">): void => store.setItem(DEFAULT_OFFER_KEY, "answered");

/**
 * The model to offer as the default: the first one that can run, once a download or a scan found
 * one, while no default is set, local models are on and the offer was not answered.
 */
export function defaultOffer(
  listing: Pick<LocalModelListResult, "default_model" | "local_enabled" | "models">,
  answered: boolean,
): LocalModelRow | null {
  if (answered || listing.default_model || !listing.local_enabled) return null;
  return listing.models.find((row) => row.enabled && !row.problem && !row.recovery && (row.loaded || row.placement !== "none")) ?? null;
}

/**
 * A model's tuned profile and its newest tuning run. Both are keyed by the model id, as the daemon
 * keeps them.
 */
export function tuningOf(
  status: Pick<ModelTuneStatusResult, "models" | "runs"> | null,
  id: string,
): { tuned: TunedModel | undefined; run: TuneRun | undefined } {
  return { tuned: status?.models.find((one) => one.model === id), run: status?.runs.filter((one) => one.model === id).at(-1) };
}

/** What a model's row says about its tuned profile. `inUse` is `models.local.tuned_profiles`. */
export function tunedText(tuned: TunedModel | undefined, inUse: boolean): string {
  if (!tuned) return "Not tuned";
  const at = new Date(tuned.tuned_at);
  const date = Number.isNaN(at.getTime()) ? tuned.tuned_at : at.toLocaleDateString();
  const gain = tuned.gain_percent;
  const faster = gain == null ? "" : gain >= 1 ? ` · ${Math.round(gain)}% faster` : " · no faster";
  return `Tuned ${date}${faster}${inUse ? "" : " · tuned settings are off"}`;
}

/** What a model's row says while it is being tuned. */
export const tuningText = (run: TuneRun): string => (run.step ? `Tuning: ${run.step}` : "Tuning…");

/** `runs` (oldest first) with `run` added, or put in the place of its earlier state. */
export function mergeTuneRun(runs: TuneRun[], run: TuneRun): TuneRun[] {
  return runs.some((one) => one.run_id === run.run_id) ? runs.map((one) => (one.run_id === run.run_id ? run : one)) : [...runs, run];
}

/**
 * The model that "Auto-mode classifier without refusals" (`permissions.auto.flagged_model`) names,
 * as a spec: `known` with null when it names none, `pending` while unread, `unreadable` when the
 * daemon did not say.
 */
export type FlaggedClassifier = { kind: "pending" } | { kind: "unreadable" } | { kind: "known"; spec: string | null };

const FLAGGED_CLASSIFIER_KEY = "permissions.auto.flagged_model";

/** Reads the setting, taking a model table id to its spec, as the daemon's classifier does. */
export async function flaggedClassifier(call: Call): Promise<FlaggedClassifier> {
  try {
    const { entries } = await call<ConfigDescribeResult>("config.describe", {});
    const entry = entries.find((one) => one.key === FLAGGED_CLASSIFIER_KEY);
    if (!entry) return { kind: "unreadable" };
    const named = typeof entry.value === "string" ? entry.value.trim() : "";
    if (!named) return { kind: "known", spec: null };
    const { models } = await call<ModelListResult>("models.list");
    const row = models.find((one) => one.id === named || one.spec === named);
    return { kind: "known", spec: row?.spec ?? named };
  } catch {
    return { kind: "unreadable" };
  }
}

/**
 * Why a row cannot be made the default, or null when it can: a problem the daemon reports, the
 * model being off (`off`), or removed refusals on a model the settings let classify auto-mode
 * calls (as the default it is what routing falls back to). A flagged model stays blocked until
 * the setting has been read.
 */
export function defaultBlocked(
  row: Pick<LocalModelRow, "problem" | "recovery" | "refusals_removed">,
  spec: string,
  off: string | null,
  classifier: FlaggedClassifier,
): string | null {
  if (row.problem) return row.problem;
  if (row.recovery) return row.recovery;
  if (off !== null) return `Off: ${off}`;
  if (!row.refusals_removed) return null;
  if (classifier.kind === "pending") return "Its refusals look removed. Checking the auto-mode classifier setting…";
  if (classifier.kind === "unreadable") return "Its refusals look removed, and the auto-mode classifier setting could not be read.";
  if (classifier.spec !== spec) return null;
  return `Its refusals look removed (${row.refusals_removed}), and as the default it would become the auto-mode classifier: "Auto-mode classifier without refusals" in Settings, Permissions names it. Clear that setting first.`;
}

/**
 * Makes a model the default (`models.use`, the user's own setting: `asUser`). A flagged model's
 * classifier setting is read again first, since it can change while the page is open. Returns why
 * it was not done, or null.
 */
export async function makeDefault(
  calls: { call: Call; asUser: Call },
  row: Pick<LocalModelRow, "problem" | "refusals_removed">,
  spec: string,
): Promise<string | null> {
  const classifier: FlaggedClassifier = row.refusals_removed ? await flaggedClassifier(calls.call) : { kind: "pending" };
  const blocked = defaultBlocked(row, spec, null, classifier);
  if (blocked !== null) return blocked;
  try {
    await calls.asUser<ModelUseResult>("models.use", { model: spec });
    return null;
  } catch (failure) {
    return errorMessage(failure);
  }
}
