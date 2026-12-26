// The model table: every model delegation can use, searchable and sortable. Favourites come
// first and hidden models last, in a collapsed group (modelPrefs.ts). A row's favourite and hide
// toggles show on hover or focus (and stay shown while set). The panel also carries the Local
// models summary: its state in words and the one primary action, which opens the wide Local
// models page (the panel itself can be as narrow as its column's 280 px minimum).

import { ChevronDown, ChevronUp, CloudDownload, SlidersHorizontal } from "lucide-react";
import { useId, useMemo, useState } from "react";

import type { LocalModelListResult, ModelListResult, ModelRow } from "@imperium/protocol";

import { Badge, EmptyState } from "@imperium/ui";
import { IconButton } from "../components/IconButton";
import { Tooltip } from "../components/Tooltip";
import { isCloudSpec } from "../models/cloudCatalogue";
import { localSummary } from "../models/localModels";
import { arrangeModels, markOf } from "../models/modelPrefs";
import { useModelMarks } from "../settings/settings";
import { HiddenGroupRow, ModelMarkButtons } from "./ModelMarks";

type SortKey = "id" | "location" | "tier" | "price";

const TIER_ORDER = { basic: 0, standard: 1, strong: 2, frontier: 3 } as const;

const price = (row: ModelRow): number => (row.input_usd_per_mtok ?? 0) + (row.output_usd_per_mtok ?? 0);

function compare(a: ModelRow, b: ModelRow, key: SortKey): number {
  switch (key) {
    case "id":
      return a.id.localeCompare(b.id);
    case "location":
      return a.location.localeCompare(b.location) || a.id.localeCompare(b.id);
    case "tier":
      return TIER_ORDER[a.tier] - TIER_ORDER[b.tier] || a.id.localeCompare(b.id);
    case "price":
      return price(a) - price(b) || a.id.localeCompare(b.id);
  }
}

// An Imperium Cloud row has no local price: the gateway's charge is the cost, in the account's
// currency, shown in the picker and the Usage panel, not as a bare-dollar figure here.
const formatPrice = (row: ModelRow): string =>
  isCloudSpec(row.spec)
    ? "billed by Imperium Cloud"
    : row.input_usd_per_mtok === null && row.output_usd_per_mtok === null
    ? "free"
    : `US$${row.input_usd_per_mtok ?? 0} / US$${row.output_usd_per_mtok ?? 0}`;

/**
 * Local models in a side column: the switch's state as a badge, the count in words and one primary
 * action. Everything else (folders, the runtime, each model's actions) is on the wide page it opens.
 * Until the listing is read the state is not known, so no badge claims one (localSummary).
 */
function LocalSummary({ local, on, onOpen }: { local: LocalModelListResult | null; on: boolean; onOpen: () => void }) {
  const { state, text } = localSummary(local, on);
  return (
    <section className="card models-local-summary" aria-label="Local models">
      <div className="models-local-state">
        <strong>Local models</strong>
        {state && <Badge tone={state === "on" ? "ok" : "neutral"}>{state}</Badge>}
        <span className="muted">{text}</span>
      </div>
      <button type="button" className="primary small" onClick={onOpen}>
        Open Local models
      </button>
    </section>
  );
}

export function ModelsPanel({
  table,
  onConfigure,
  onAddCloudModel,
  onServer = false,
  localOn = true,
  local = null,
  onOpenLocal,
}: {
  table: ModelListResult | null;
  onConfigure: () => void;
  /** Opens the Imperium Cloud model picker. */
  onAddCloudModel?: () => void;
  /** The models are a server's, which adds Imperium Cloud models for no connection. */
  onServer?: boolean;
  /** `models.local.enabled`: while off, the summary says so. Shown only once `local` is read. */
  localOn?: boolean;
  /** The local models listing, for the summary's count. */
  local?: LocalModelListResult | null;
  /** Opens the Local models page: the summary's one action. */
  onOpenLocal: () => void;
}) {
  const filterHintId = useId();
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<{ key: SortKey; descending: boolean }>({ key: "id", descending: false });
  const [showHidden, setShowHidden] = useState(false);
  const { marks, toggle } = useModelMarks();

  const rows = useMemo(() => {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    const matching = (table?.models ?? []).filter((row) => {
      const text = [row.id, row.alias ?? "", row.spec, row.location, row.tier, ...row.tags].join(" ").toLowerCase();
      return words.every((word) => text.includes(word));
    });
    const sorted = [...matching].sort((a, b) => compare(a, b, sort.key));
    return arrangeModels(sort.descending ? sorted.reverse() : sorted, (row) => row.spec, marks);
  }, [table, query, sort, marks]);

  const summary = (
    <>
      <LocalSummary local={local} on={localOn} onOpen={onOpenLocal} />
      {onServer && <p className="muted">A server adds Imperium Cloud models for no connection. Add them on the server.</p>}
    </>
  );

  if (!table || table.models.length === 0) {
    // The summary comes after the empty state, which leads the panel. The two share one element: a
    // panel's child that holds an empty state shows each of its parts whole or leaves it out
    // (shell/columns.css), so a stacked panel too low for the summary's card does not draw its top edge.
    return (
      <div className="models-empty">
        <EmptyState
          className="compact"
          title="No model table yet"
          body={
            <>
              Add one in Settings → Models{onAddCloudModel ? " or from Imperium Cloud" : ""}.
            </>
          }
          action={
            onAddCloudModel && (
              <button className="small" onClick={onAddCloudModel}>
                <CloudDownload aria-hidden="true" /> Add a cloud model
              </button>
            )
          }
        />
        {summary}
      </div>
    );
  }

  const header = (key: SortKey, label: string) => (
    <th aria-sort={sort.key === key ? (sort.descending ? "descending" : "ascending") : "none"}>
      <button
        className="sort"
        onClick={() => setSort((current) => ({ key, descending: current.key === key && !current.descending }))}
      >
        {label}
        {sort.key === key &&
          (sort.descending ? <ChevronDown aria-hidden="true" /> : <ChevronUp aria-hidden="true" />)}
      </button>
    </th>
  );

  const modelRow = (row: ModelRow, hidden: boolean) => (
    <tr
      key={row.id}
      className={[row.endpoint_configured && row.enabled ? null : "unusable", hidden ? "model-hidden" : null].filter(Boolean).join(" ") || undefined}
    >
      <td className="model-id-cell">
        {/* The id and the full model spec: on hover, keyboard focus and a tap, never a native title. */}
        <Tooltip text={row.alias ? `${row.id} · ${row.spec}` : row.spec} tapToShow>
          <span className="model-name" tabIndex={0}>
            {row.alias ?? row.id}
          </span>
        </Tooltip>
        {!row.enabled && <Badge className="off">off</Badge>}
        <span className="model-sub sub-where muted">
          {row.location} · {row.tier}
        </span>
        {row.tags.length > 0 && <span className="model-sub sub-tags muted">{row.tags.join(", ")}</span>}
      </td>
      <td>
        <Badge tone={row.location === "local" ? "ok" : "accent"}>{row.location}</Badge>
      </td>
      <td>{row.tier}</td>
      <td className="model-price">{formatPrice(row)}</td>
      <td className="model-tags">{row.tags.join(", ")}</td>
      <td className="model-marks-cell">
        <ModelMarkButtons name={row.id} mark={markOf(marks, row.spec)} onToggle={(mark) => toggle(row.spec, mark)} />
      </td>
    </tr>
  );

  return (
    <div className="models">
      {summary}
      <div className="models-toolbar">
        {/* No tooltip on the field: a text field shows one on every click into it, over the summary's action above. */}
        <input
          type="search"
          className="field"
          placeholder="Filter models"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          aria-label="Filter models"
          aria-describedby={filterHintId}
        />
        <span id={filterHintId} className="visually-hidden">
          Matches the id, alias, model, location, tier and tags
        </span>
        <span className="muted">
          prefer {table.prefer} · {table.rules} rule{table.rules === 1 ? "" : "s"}
        </span>
        {onAddCloudModel && (
          <IconButton
            icon={CloudDownload}
            className="panel-tool"
            onClick={onAddCloudModel}
            label="Add an Imperium Cloud model"
            tooltip="Add a model from the Imperium Cloud catalogue to the model table"
          />
        )}
        <IconButton
          icon={SlidersHorizontal}
          className="panel-tool"
          onClick={onConfigure}
          label="Configure models"
          tooltip="Configure models: the table, routing rules, and endpoints"
        />
      </div>
      <table className="table compact models-table">
        <thead>
          <tr>
            {header("id", "Id")}
            {header("location", "Where")}
            {header("tier", "Tier")}
            {header("price", "US$/Mtok in/out")}
            <th>Tags</th>
            <th>
              <span className="visually-hidden">Favourite or hide</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {[...rows.favourites, ...rows.normal].map((row) => modelRow(row, false))}
          {rows.hidden.length > 0 && (
            <HiddenGroupRow count={rows.hidden.length} open={showHidden} colSpan={6} onToggle={() => setShowHidden((open) => !open)} />
          )}
          {showHidden && rows.hidden.map((row) => modelRow(row, true))}
        </tbody>
      </table>
    </div>
  );
}
