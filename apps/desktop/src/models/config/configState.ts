// The model configuration dialog's state: the daemon's configuration, what is selected, the unsaved
// drafts and switches, and what is derived from them (selection, availability, edited or not).

import { errorMessage as message } from "../../shared/errorMessage.ts";
import { useEffect, useMemo, useRef, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { LocalLaunchSettings, LocalModelConfig, ModelConfigResult, ModelSetConfigParams, TableModelConfig, TableModelSettings } from "@imperium/protocol";

import { defaultTurnedOff, disabledToSave, offSpecs, replacementDefaults, type AvailabilityInput, type Switches } from "../modelAvailability";
import { localDraft, localSettings, normLocal, normTable, same, tableDraft, tableSettings, type LocalDraft, type TableDraft } from "../modelConfigDrafts";

/** Where the dialog opens: a model by id, or with none the Local models page (local) or the first row (table). */
export type ModelDialogTarget = { tab: "local" | "table"; id?: string };

/** The spec a local model is used by. */
export const localSpecOf = (model: LocalModelConfig): string => `${model.runtime}:${model.id}`;

/** The dialog's own state and the first read of the configuration. */
export function useConfigState(client: DaemonClient | null, target: ModelDialogTarget) {
  const [config, setConfig] = useState<ModelConfigResult | null>(null);
  const [tab, setTab] = useState(target.tab);
  const [selected, setSelected] = useState<string | null>(target.id ?? null);
  const [query, setQuery] = useState("");
  const [localDrafts, setLocalDrafts] = useState<Record<string, LocalDraft>>({});
  const [tableDrafts, setTableDrafts] = useState<Record<string, TableDraft>>({});
  /** "Use this model" switches of local models, by spec, not saved yet. */
  const [localSwitches, setLocalSwitches] = useState<Record<string, boolean>>({});
  /** The model to make the default when the current default is switched off. */
  const [newDefault, setNewDefault] = useState("");
  const [preview, setPreview] = useState<LocalModelConfig | null>(null);
  const [previewError, setPreviewError] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [applied, setApplied] = useState(false);

  const loadConfig = () => {
    client?.call<ModelConfigResult>("models.config").then(setConfig, (e) => setError(message(e)));
  };
  useEffect(loadConfig, [client]);
  return {
    config, setConfig, tab, setTab, selected, setSelected, query, setQuery, localDrafts, setLocalDrafts,
    tableDrafts, setTableDrafts, localSwitches, setLocalSwitches, newDefault, setNewDefault, preview, setPreview,
    previewError, setPreviewError, error, setError, saving, setSaving, applied, setApplied, loadConfig,
  };
}

/** The dialog's state. */
export type ConfigState = ReturnType<typeof useConfigState>;

/** The model on show: the Local models page, a local model or a table row, kept valid as the configuration changes. */
export function useSelection(s: ConfigState, target: ModelDialogTarget, onLocalPage?: (shown: boolean) => void) {
  const { config, tab, selected, setTab, setSelected } = s;
  const localById = useMemo(() => new Map((config?.local ?? []).map((m) => [m.id, m])), [config]);
  const tableById = useMemo(() => new Map((config?.table ?? []).map((m) => [m.id, m])), [config]);

  // Keep a valid selection. On the local tab no selection is the Local models page, and a model
  // that is gone goes back to it; on the table tab the first row, or the page when there is none.
  const overview = tab === "local" && selected === null;
  // A new target while open (the titlebar's Local models button over Reconfigure's dialog) moves to it.
  useEffect(() => {
    setTab(target.tab);
    setSelected(target.id ?? null);
  }, [target]);
  const pageShown = useRef(onLocalPage);
  pageShown.current = onLocalPage;
  useEffect(() => pageShown.current?.(overview), [overview]);
  useEffect(() => () => pageShown.current?.(false), []);
  useEffect(() => {
    if (!config || overview) return;
    const ids = (tab === "local" ? config.local : config.table).map((m) => m.id);
    if (selected && ids.includes(selected)) return;
    if (tab === "table" && ids.length > 0) {
      setSelected(ids[0]);
    } else {
      setTab("local");
      setSelected(null);
    }
  }, [config, tab, selected, overview]);

  const selectedLocal = tab === "local" && selected ? localById.get(selected) : undefined;
  const selectedTable = tab === "table" && selected ? tableById.get(selected) : undefined;
  const selectedAlias = selectedLocal?.saved.alias ?? selectedTable?.effective.alias ?? null;
  return { localById, tableById, overview, selectedLocal, selectedTable, selectedAlias };
}

/** The selection. */
export type Selection = ReturnType<typeof useSelection>;

/** Which models are off, with the switches not saved yet, and what could replace a default switched off. */
export function useAvailability({ config, tableDrafts, localSwitches }: ConfigState) {
  const availability: AvailabilityInput | null = useMemo(
    () =>
      config && {
        disabled: config.disabled ?? [],
        local: config.local.map(localSpecOf),
        rows: config.table.map((row) => ({ id: row.id, spec: row.spec, enabled: row.effective.enabled })),
        defaultModel: config.default_model ?? null,
      },
    [config],
  );
  const switches: Switches = useMemo(() => {
    const rows: Record<string, boolean> = {};
    for (const [id, draft] of Object.entries(tableDrafts)) {
      if (draft.enabled !== null) rows[id] = draft.enabled;
    }
    return { local: localSwitches, rows };
  }, [localSwitches, tableDrafts]);
  const off = useMemo(() => (availability ? offSpecs(availability, switches) : new Set<string>()), [availability, switches]);
  const defaultOff = availability ? defaultTurnedOff(availability, switches) : null;
  const replacements = useMemo(() => {
    if (!config || defaultOff === null) return [];
    const specs = [
      ...config.local.map((model) => ({ spec: localSpecOf(model), usable: true })),
      ...config.table.map((row) => ({ spec: row.spec, usable: row.endpoint_configured })),
    ];
    return replacementDefaults(specs, off, defaultOff);
  }, [config, defaultOff, off]);
  return { switches, off, defaultOff, replacements };
}

/** The availability. */
export type Availability = ReturnType<typeof useAvailability>;

/** Debounced dry run of the selected model: live estimate and the server's validation message. */
export function usePreview(client: DaemonClient | null, s: ConfigState, sel: Selection) {
  const { localDrafts, tableDrafts, setPreview, setPreviewError } = s;
  const { selectedLocal, selectedTable } = sel;
  const selectedLocalDraft = selectedLocal ? localDrafts[selectedLocal.id] : undefined;
  const selectedTableDraft = selectedTable ? tableDrafts[selectedTable.id] : undefined;
  useEffect(() => {
    setPreview(null);
    setPreviewError(null);
    if (!client) return;
    const params: ModelSetConfigParams = { local: [], table: [], hidden: null, disabled: null, dry_run: true };
    try {
      if (selectedLocal && selectedLocalDraft) {
        params.local.push({ id: selectedLocal.id, settings: localSettings(selectedLocalDraft, selectedLocal) });
      } else if (selectedTable && selectedTableDraft) {
        params.table.push({ id: selectedTable.id, settings: tableSettings(selectedTableDraft) });
      } else {
        return;
      }
    } catch (e) {
      setPreviewError(message(e));
      return;
    }
    let live = true;
    const timer = setTimeout(() => {
      client.call<ModelConfigResult>("models.set_config", params).then(
        (result) => {
          if (live) setPreview(result.local.find((m) => m.id === selectedLocal?.id) ?? null);
        },
        (e) => {
          if (live) setPreviewError(message(e));
        },
      );
    }, 500);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [client, selectedLocal, selectedTable, selectedLocalDraft, selectedTableDraft]);
  return { selectedLocalDraft, selectedTableDraft };
}

/** What differs from what is saved, and the setters that edit the drafts and switches. */
export function useEdits(s: ConfigState, sel: Selection, avail: Availability) {
  const { config, localDrafts, tableDrafts, localSwitches, newDefault, setLocalDrafts, setTableDrafts, setLocalSwitches } = s;
  const { localById, tableById } = sel;
  /** One model's settings if its form differs from what is saved; throws a validation message. */
  const localChange = (model: LocalModelConfig): LocalLaunchSettings | null => {
    const draft = localDrafts[model.id];
    if (!draft) return null;
    const settings = localSettings(draft, model);
    return same(normLocal(settings), normLocal(model.saved)) ? null : settings;
  };
  const tableChange = (row: TableModelConfig): TableModelSettings | null => {
    const draft = tableDrafts[row.id];
    if (!draft) return null;
    const settings = tableSettings(draft);
    return same(normTable(settings), normTable(row.saved)) ? null : settings;
  };

  const collect = (): ModelSetConfigParams => {
    const params: ModelSetConfigParams = {
      local: [],
      table: [],
      hidden: null,
      disabled: config ? disabledToSave(config.disabled ?? [], avail.switches) : null,
      dry_run: false,
    };
    for (const model of config?.local ?? []) {
      const settings = localChange(model);
      if (settings) params.local.push({ id: model.id, settings });
    }
    for (const row of config?.table ?? []) {
      const settings = tableChange(row);
      if (settings) params.table.push({ id: row.id, settings });
    }
    // The daemon refuses to switch off the default model: another one is chosen first.
    if (avail.defaultOff !== null && newDefault === "") {
      throw new Error(`${avail.defaultOff} is your default model: choose another default model before switching it off`);
    }
    return params;
  };

  const changed = (id: string, kind: "local" | "table"): boolean => {
    try {
      if (kind === "local") {
        const model = localById.get(id);
        return model ? localChange(model) !== null || localSpecOf(model) in localSwitches : false;
      }
      const row = tableById.get(id);
      return row ? tableChange(row) !== null : false;
    } catch {
      return true;
    }
  };
  const dirty =
    config !== null &&
    (config.local.some((m) => changed(m.id, "local")) ||
      config.table.some((r) => changed(r.id, "table")) ||
      disabledToSave(config.disabled ?? [], avail.switches) !== null);

  const setLocal = (model: LocalModelConfig, patch: Partial<LocalDraft>) =>
    setLocalDrafts((all) => ({ ...all, [model.id]: { ...(all[model.id] ?? localDraft(model.saved)), ...patch } }));
  const setTable = (row: TableModelConfig, patch: Partial<TableDraft>) =>
    setTableDrafts((all) => ({ ...all, [row.id]: { ...(all[row.id] ?? tableDraft(row.saved)), ...patch } }));
  /** Switches a local model: back to what is saved when it matches, so it is not "edited". */
  const switchLocal = (model: LocalModelConfig, on: boolean) =>
    setLocalSwitches((all) => {
      const { [localSpecOf(model)]: _old, ...rest } = all;
      return on === (config?.disabled ?? []).every((spec) => spec !== localSpecOf(model)) ? rest : { ...rest, [localSpecOf(model)]: on };
    });
  return { collect, changed, dirty, setLocal, setTable, switchLocal };
}

/** The edits. */
export type Edits = ReturnType<typeof useEdits>;
