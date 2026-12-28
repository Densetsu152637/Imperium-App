// The model configuration dialog's navigation: the search box, the Local models page, the local
// models and the model table, favourites first and hidden models last.

import { Boxes, Cpu, HardDrive, Search } from "lucide-react";
import type { LocalModelConfig, TableModelConfig } from "@imperium/protocol";

import { matches, DialogNavGroup, DialogNavItem } from "../../components/Dialog";
import { Badge } from "@imperium/ui";
import { arrangeModels, markOf, type ModelMarks } from "../modelPrefs";

import { localSpecOf, type ConfigState, type Selection } from "./configState";

type Item = LocalModelConfig | TableModelConfig;

const specOf = (item: Item) => ("spec" in item ? item.spec : localSpecOf(item));
const aliasOf = (item: Item): string | null => ("spec" in item ? item.effective.alias : item.saved.alias);

/** One item's entry: its name and alias, the badges, and a click that selects it. */
function NavEntry({
  item,
  kind,
  s,
  off,
  localOff,
  changed,
  modelMarks,
}: {
  item: Item;
  kind: "local" | "table";
  s: ConfigState;
  off: Set<string>;
  localOff: boolean;
  changed: (id: string, kind: "local" | "table") => boolean;
  modelMarks: ModelMarks;
}) {
  const { config, tab, selected, tableDrafts, setTab, setSelected } = s;
  const local = kind === "local" ? (item as LocalModelConfig) : undefined;
  const row = kind === "table" ? (item as TableModelConfig) : undefined;
  const mark = markOf(modelMarks, specOf(item));
  const alias = aliasOf(item);
  // A table row is off by its own switch (or its model's); a local model by the list.
  const isOff = row
    ? (config?.disabled ?? []).includes(row.spec) || !(tableDrafts[row.id]?.enabled ?? row.effective.enabled)
    : localOff || off.has(specOf(item));
  return (
    <DialogNavItem
      icon={kind === "local" ? Cpu : Boxes}
      active={tab === kind && selected === item.id}
      dimmed={mark === "hidden" || isOff}
      title={alias ? `${alias} (${item.id})` : item.id}
      onClick={() => {
        setTab(kind);
        setSelected(item.id);
      }}
      badges={
        <>
          {isOff && <Badge className="off">off</Badge>}
          {mark === "favourite" && <Badge>favourite</Badge>}
          {mark === "hidden" && <Badge className="off">hidden</Badge>}
          {local && <Badge>{local.runtime}</Badge>}
          {row && <Badge tone={row.location === "local" ? "ok" : "accent"}>{row.location}</Badge>}
          {local?.loaded && <Badge tone="ok">loaded</Badge>}
          {local?.reload_pending && <Badge>reload pending</Badge>}
          {changed(item.id, kind) && <Badge tone="accent">edited</Badge>}
        </>
      }
    >
      {alias ? (
        <>
          {alias} <span className="muted">{item.id}</span>
        </>
      ) : (
        item.id
      )}
    </DialogNavItem>
  );
}

/** What `ModelNav` reads: the state, the selection and the edits. */
interface ModelNavProps {
  s: ConfigState;
  sel: Selection;
  off: Set<string>;
  /** Local models are off as a whole. */
  localOff: boolean;
  changed: (id: string, kind: "local" | "table") => boolean;
  modelMarks: ModelMarks;
}

/** The dialog's navigation (it fills the Dialog's `nav`). */
export function ModelNav({ s, sel, off, localOff, changed, modelMarks }: ModelNavProps) {
  const { config, query, setQuery, tab, selected, setTab, setSelected } = s;
  // Favourites first and hidden models last, as in the model panels (modelPrefs.ts).
  const arrange = <T extends Item>(list: T[]): T[] => {
    const arranged = arrangeModels<T>(
      list.filter((item) => matches(query, item.id, specOf(item), aliasOf(item) ?? "")),
      specOf,
      modelMarks,
    );
    return [...arranged.favourites, ...arranged.normal, ...arranged.hidden];
  };
  // Only the models that are on stand here; one that is open or has unsaved edits stays until
  // it is left or saved, so no edit is lost. The rest are switched on on the Local models page.
  const onLeft = (item: Item) =>
    (!localOff && !off.has(specOf(item))) || changed(item.id, "local") || (tab === "local" && selected === item.id);
  const locals = config?.local ?? [];
  const localItems = arrange(locals).filter(onLeft);
  const offCount = locals.length - locals.filter(onLeft).length;
  const showOverview = () => {
    setTab("local");
    setSelected(null);
  };
  const tableItems = arrange(config?.table ?? []);
  const entry = (item: Item, kind: "local" | "table") => (
    <NavEntry key={`${kind}:${item.id}`} item={item} kind={kind} s={s} off={off} localOff={localOff} changed={changed} modelMarks={modelMarks} />
  );
  return (
    <>
      <label className="search-field settings-search">
        <Search aria-hidden="true" />
        <input
          type="search"
          placeholder="Search models"
          aria-label="Search models"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          autoFocus
        />
      </label>
      <DialogNavGroup label="Local models">
        <DialogNavItem
          icon={HardDrive}
          active={sel.overview}
          onClick={showOverview}
          title="Folders, downloads, the runtime, and every local model's actions"
        >
          Local models
        </DialogNavItem>
        {localItems.map((item) => entry(item, "local"))}
        {config && !localOff && localItems.length === 0 && (locals.length === 0 || arrange(locals).length === 0) && (
          <span className="settings-nav-empty">{query.trim() ? "No matches." : "No local models found."}</span>
        )}
        {!localOff && offCount > 0 && (
          <button type="button" className="ghost small settings-nav-off" onClick={showOverview}>
            {offCount} off, see Local models
          </button>
        )}
      </DialogNavGroup>
      <DialogNavGroup label="Model table">
        {tableItems.map((item) => entry(item, "table"))}
        {config && tableItems.length === 0 && (
          <span className="settings-nav-empty">{query.trim() ? "No matches." : "The model table is empty."}</span>
        )}
      </DialogNavGroup>
    </>
  );
}
