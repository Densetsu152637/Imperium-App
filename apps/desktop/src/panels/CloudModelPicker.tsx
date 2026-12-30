// The Imperium Cloud model picker: the catalogue the gateway offers (fetched by the daemon only
// while signed in, and again each time this opens), with each model's price, context window,
// capabilities and the data policy of every provider route, and an Add button that writes the
// model into the model table at the tier the user picks (suggested from the catalogue). A
// catalogue model is never routable until it is added. Prices are the daemon's own strings, with
// "A$" or "US$"; this file formats no amount.

import { Plus } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";

import type { CloudCatalogueModel, CloudCatalogueResult, CloudStatusResult } from "@imperium/protocol";

import { Badge, EmptyState, Notice } from "@imperium/ui";
import { Dialog } from "../components/Dialog";
import { LoadingState } from "../components/LoadingState";
import { CloudSignInRow } from "../settings/CloudSignInRow";
import { Select } from "../components/Select";
import {
  addCloudModel,
  anyRouteTrains,
  capabilityLabels,
  catalogueNote,
  CLOUD_TIERS,
  contextLabel,
  fetchOnOpen,
  filterCatalogue,
  NOT_ROUTED_NOTE,
  priceLine,
  routeLine,
  startingTier,
  type CloudTier,
} from "../models/cloudCatalogue";
import type { Call } from "../models/localModels";
import { message } from "../shared/plainText";

const TIER_OPTIONS = CLOUD_TIERS.map((tier) => ({ value: tier, label: tier }));

export function CloudModelPicker({
  call,
  callAsUser,
  onClose,
  onAdded,
}: {
  /** The webview's own connection: reads the catalogue. */
  call: Call;
  /** The app's own connection: the add is the user's own call. */
  callAsUser: Call;
  onClose: () => void;
  /** The model table changed: the panel fetches it again. */
  onAdded: () => void;
}) {
  const [result, setResult] = useState<CloudCatalogueResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [tiers, setTiers] = useState<Record<string, CloudTier>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [added, setAdded] = useState<Record<string, string>>({});

  // Opening the picker asks the daemon for a fresh catalogue, once: the caller is held in a ref, so
  // a new `call` function on an app re-render does not ask again.
  const callRef = useRef(call);
  callRef.current = call;
  useEffect(() => fetchOnOpen(callRef.current, setResult, (failure) => setError(message(failure))), []);
  // Signed out, the same dialog opens here; after it the catalogue is asked for again.
  const [available, setAvailable] = useState<boolean | undefined>(undefined);
  const signedOut = result?.signed_in === false;
  useEffect(() => {
    if (!signedOut) return;
    callRef.current<CloudStatusResult>("cloud.status", {}).then((status) => setAvailable(status.available), () => undefined);
  }, [signedOut]);
  const signInCaller = useMemo(() => ({ call: <T,>(method: string, params?: unknown) => callAsUser<T>(method, params) }), [callAsUser]);
  const afterSignIn = () => {
    fetchOnOpen(callRef.current, setResult, (failure) => setError(message(failure)));
  };

  const shown = useMemo(() => filterCatalogue(result?.models ?? [], query), [result, query]);
  const note = result ? catalogueNote(result) : null;

  const add = async (model: CloudCatalogueModel) => {
    const tier = tiers[model.id] ?? startingTier(model);
    setBusy(model.id);
    setError(null);
    try {
      const done = await addCloudModel(callAsUser, model, tier);
      setAdded((all) => ({ ...all, [model.id]: done.row_id }));
      onAdded();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(null);
    }
  };

  const row = (model: CloudCatalogueModel) => {
    const inTable = model.added || added[model.id] !== undefined;
    return (
      <li key={model.id} className="cloud-model">
        <div className="cloud-model-head">
          <span className="cloud-model-id">{model.id}</span>
          {inTable && <Badge tone="ok">in your table{added[model.id] ? ` as ${added[model.id]}` : ""}</Badge>}
        </div>
        <p className="cloud-model-line muted">
          {contextLabel(model.context_window)} · {priceLine(model)}
        </p>
        <p className="cloud-model-line muted">{capabilityLabels(model).join(", ") || "no listed capabilities"}</p>
        <ul className="cloud-model-routes" aria-label={`Data policy of ${model.id}`}>
          {model.data_policy.map((route) => (
            <li key={route.provider} className={route.trains_on_data ? "trains" : undefined}>
              {routeLine(route)}
            </li>
          ))}
        </ul>
        {anyRouteTrains(model) && <Badge tone="warn">a route trains on your data</Badge>}
        {!inTable && (
          <div className="cloud-model-add">
            <Select
              size="small"
              aria-label={`Tier for ${model.id}`}
              value={tiers[model.id] ?? startingTier(model)}
              options={TIER_OPTIONS}
              onChange={(value) => setTiers((all) => ({ ...all, [model.id]: value as CloudTier }))}
            />
            <button className="small" disabled={busy !== null} onClick={() => void add(model)}>
              <Plus aria-hidden="true" /> Add to model table
            </button>
          </div>
        )}
      </li>
    );
  };

  return (
    <Dialog label="Add an Imperium Cloud model" title="Add an Imperium Cloud model" onClose={onClose}>
      <div className="cloud-picker">
        {error && <Notice tone="danger">{error}</Notice>}
        {note && <Notice tone={result?.signed_in ? "warn" : "info"}>{note}</Notice>}
        {!result && !error && <LoadingState label="Fetching the catalogue…" />}
        {signedOut && <CloudSignInRow caller={signInCaller} signedIn={false} available={available} onChange={afterSignIn} />}
        {result && result.signed_in && (
          <>
            <input
              type="search"
              className="field"
              placeholder="Filter by model, provider or capability"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              aria-label="Filter the catalogue"
            />
            <p className="muted cloud-picker-note">{NOT_ROUTED_NOTE}</p>
            {shown.length === 0 ? (
              <EmptyState title={result.models.length === 0 ? "No models to show" : "No model matches that filter"} />
            ) : (
              <ul className="cloud-models">{shown.map(row)}</ul>
            )}
          </>
        )}
      </div>
    </Dialog>
  );
}
