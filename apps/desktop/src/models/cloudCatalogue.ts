// The Imperium Cloud model picker's logic, as pure functions over an injected `call`, so tests
// drive them without a window (test/cloudCatalogue.test.ts). The daemon fetches and caches the
// catalogue (`cloud.catalogue`, only while signed in) and writes the model-table row (`cloud.add_model`,
// the user's own call); nothing here formats an amount: every price is the daemon's own string, with
// "A$" or "US$", never a bare dollar sign.

import type { CloudAddModelResult, CloudCatalogueModel, CloudCatalogueResult, CloudRoutePolicy } from "@imperium/protocol";

import type { Call } from "./localModels.ts";

/** The four tiers a row may have, in the order the picker offers them. */
export const CLOUD_TIERS = ["basic", "standard", "strong", "frontier"] as const;
export type CloudTier = (typeof CLOUD_TIERS)[number];

/** What the picker says when nobody is signed in to Imperium Cloud. */
export const SIGNED_OUT_NOTE =
  "Sign in to Imperium Cloud to browse its models: run `imperium cloud login`, or sign in from the app. Nothing is asked of the cloud until you do.";

/** What the picker says under the list: a catalogue model is only usable once it is in the table. */
export const NOT_ROUTED_NOTE =
  "A model from this list is never used by routing or by agents until you add it to your model table. It is billed to your Imperium Cloud balance when it is used.";

/** The prefix of an Imperium Cloud row's spec. */
export const CLOUD_SPEC_PREFIX = "imperium:";

/** Whether a model-table spec is an Imperium Cloud model. */
export const isCloudSpec = (spec: string): boolean => spec.startsWith(CLOUD_SPEC_PREFIX);

/**
 * Fetches the catalogue. `opened` says the panel or picker was just opened, so the daemon fetches
 * again instead of using its cache (which it refreshes on its own at most once an hour).
 */
export const loadCatalogue = (call: Call, opened: boolean): Promise<CloudCatalogueResult> =>
  call<CloudCatalogueResult>("cloud.catalogue", { opened });

/**
 * Adds a catalogue model to the model table at the tier the user chose. The daemon builds the row
 * (`location = "cloud"`, the tags from the model's capabilities, its context window) from its own
 * copy of the catalogue; only the id and the tier are sent. `call` must be the user's own caller
 * (`userCaller`): the daemon answers only the desktop app or a process of the user's own.
 */
export const addCloudModel = (call: Call, model: Pick<CloudCatalogueModel, "id">, tier: CloudTier): Promise<CloudAddModelResult> =>
  call<CloudAddModelResult>("cloud.add_model", { id: model.id, tier });

/**
 * What the picker does once, when it opens: asks for a fresh catalogue (`opened: true`) and hands
 * the answer or the failure to the callbacks, unless cancelled first. Returns the cancel function.
 * The picker runs it from an effect with no dependencies, so a re-render of the app (a daemon
 * event, a refreshed model table) never asks again.
 */
export function fetchOnOpen(call: Call, onResult: (result: CloudCatalogueResult) => void, onError: (failure: unknown) => void): () => void {
  let live = true;
  loadCatalogue(call, true).then(
    (answer) => live && onResult(answer),
    (failure) => live && onError(failure),
  );
  return () => {
    live = false;
  };
}

/** The tier the picker starts on for a model: the daemon's suggestion, from its output price. */
export const startingTier = (model: Pick<CloudCatalogueModel, "suggested_tier">): CloudTier => model.suggested_tier;

/** Models matching every word of `query` in their id, provider or tags; all when it is empty. */
export function filterCatalogue(models: readonly CloudCatalogueModel[], query: string): CloudCatalogueModel[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  return models.filter((model) => {
    const text = [model.id, model.owned_by, ...model.tags, model.reasoning ? "reasoning" : "", model.vision ? "vision" : ""].join(" ").toLowerCase();
    return words.every((word) => text.includes(word));
  });
}

/** "200K tokens", "1M tokens" (rounded for display). */
export function contextLabel(tokens: number): string {
  if (tokens >= 1_000_000) return `${trim(tokens / 1_000_000)}M tokens`;
  if (tokens >= 1000) return `${trim(tokens / 1000)}K tokens`;
  return `${tokens} tokens`;
}

const trim = (value: number): string => String(Math.round(value * 10) / 10);

/** The price line: the daemon's own amount strings, per million tokens. */
export const priceLine = (model: Pick<CloudCatalogueModel, "pricing">): string =>
  `${model.pricing.input_display} in, ${model.pricing.output_display} out per million tokens`;

/** The capabilities a model has, as short labels. */
export function capabilityLabels(model: Pick<CloudCatalogueModel, "tools" | "vision" | "reasoning" | "prompt_caching">): string[] {
  const labels: string[] = [];
  if (model.tools) labels.push("tools");
  if (model.vision) labels.push("images");
  if (model.reasoning) labels.push("reasoning");
  if (model.prompt_caching) labels.push("prompt caching");
  return labels;
}

/** What one provider route does with the data it is sent, in plain words. */
export function routeLine(route: CloudRoutePolicy): string {
  const parts = [route.trains_on_data ? "trains on your data" : "does not train on your data"];
  if (route.zdr) parts.push("zero data retention");
  else if (route.retention_days === null) parts.push("retention not stated");
  else if (route.retention_days === 0) parts.push("keeps nothing");
  else parts.push(`keeps data ${route.retention_days} day${route.retention_days === 1 ? "" : "s"}`);
  parts.push(route.regions.length > 0 ? `regions: ${route.regions.join(", ")}` : "regions not stated");
  return `${route.provider}: ${parts.join("; ")}`;
}

/** Whether any route of the model trains on the data it is sent. */
export const anyRouteTrains = (model: Pick<CloudCatalogueModel, "data_policy">): boolean => model.data_policy.some((route) => route.trains_on_data);

/** A note for the top of the picker: why the list is empty or old, or null when it is current. */
export function catalogueNote(result: Pick<CloudCatalogueResult, "signed_in" | "stale" | "error" | "models">): string | null {
  if (!result.signed_in) return SIGNED_OUT_NOTE;
  if (result.error) {
    return result.stale
      ? `Could not refresh the catalogue, so this is the last one fetched: ${result.error}`
      : `Could not fetch the catalogue: ${result.error}`;
  }
  return null;
}
