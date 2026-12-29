// The Models tab: a model-table row's endpoint, name and settings.

import type { ReactNode } from "react";
import type { LocalModelConfig, TableModelConfig } from "@imperium/protocol";
import { TIERS, type TableDraft } from "./modelConfigDrafts.ts";
import { rowEstimate, summaryLine } from "./modelMemory.ts";
import { groupedSettings, settingFor, type TableKey, TABLE_GROUPS, TABLE_SETTINGS } from "./modelSettingsTable.ts";
import { Notice } from "@imperium/ui";
import { Select } from "../components/Select.tsx";
import { identityRows, SettingsTables, SettingRow, MemoryTable, UseRow } from "./ConfigParts.tsx";

const groups = groupedSettings(TABLE_GROUPS, TABLE_SETTINGS);
const spec = (key: TableKey) => settingFor(TABLE_SETTINGS, key);

type TableFormProps = {
  row: TableModelConfig;
  draft: TableDraft;
  local: LocalModelConfig[];
  previewError: string | null;
  /** The row's model is switched off in the local models list, which switches the row off. */
  modelOff: boolean;
  on: boolean;
  defaultChoice: ReactNode;
  onChange: (patch: Partial<TableDraft>) => void;
  onResetAll: () => void;
};

function tableRows({ row, draft, modelOff, on, defaultChoice, onChange }: TableFormProps): Record<TableKey, ReactNode> {
  const eff = row.effective;
  const priceField = (key: "input_usd_per_mtok" | "output_usd_per_mtok", hint?: string) => (
    <SettingRow key={key} spec={spec(key)} filled={draft[key] !== ""} onReset={() => onChange({ [key]: "" })} hint={hint}>
      <input
        className="field"
        type="text"
        inputMode="decimal"
        aria-label={spec(key).label}
        value={draft[key]}
        placeholder={eff[key] === null ? "free" : String(eff[key])}
        onChange={(e) => onChange({ [key]: e.target.value })}
      />
    </SettingRow>
  );
  return {
    enabled: (
      <UseRow
        key="enabled"
        spec={spec("enabled")}
        on={on}
        locked={modelOff ? "Its model is switched off in the local models list; switch that on first." : undefined}
        // Back to "not set" when it matches the configured value, so the row is not "edited".
        onSwitch={(value) => onChange({ enabled: value === eff.enabled && row.saved.enabled === null ? null : value })}
        defaultChoice={defaultChoice}
      />
    ),
    ...identityRows({
      draft, onChange, alias: spec("alias"), card: spec("card"),
      hint: `Empty shows ${row.saved.alias === null && eff.alias ? "the configured alias" : "the id"} (${row.id}).`,
      aliasPlaceholder: (row.saved.alias === null ? eff.alias : null) ?? row.id,
      cardPlaceholder: row.saved.card === null ? eff.card : null,
    }),
    tier: (
      <SettingRow key="tier" spec={spec("tier")} filled={draft.tier !== ""} onReset={() => onChange({ tier: "" })}>
        <Select
          aria-label={spec("tier").label}
          className="setting-select"
          value={draft.tier}
          onChange={(value) => onChange({ tier: value })}
          options={[{ value: "", label: `default (${eff.tier})` }, ...TIERS.map((tier) => ({ value: tier, label: tier }))]}
        />
      </SettingRow>
    ),
    tags: (
      <SettingRow key="tags" spec={spec("tags")} filled={draft.tags !== ""} onReset={() => onChange({ tags: "" })}>
        <input
          className="field"
          type="text"
          aria-label={spec("tags").label}
          value={draft.tags}
          placeholder={eff.tags.join(", ")}
          onChange={(e) => onChange({ tags: e.target.value })}
        />
      </SettingRow>
    ),
    context_window: (
      <SettingRow key="context_window" spec={spec("context_window")} filled={draft.context_window !== ""} onReset={() => onChange({ context_window: "" })}>
        <input
          className="field"
          type="text"
          inputMode="numeric"
          aria-label={spec("context_window").label}
          value={draft.context_window}
          placeholder={eff.context_window === null ? "unknown" : String(eff.context_window)}
          onChange={(e) => onChange({ context_window: e.target.value })}
        />
      </SettingRow>
    ),
    input_usd_per_mtok: priceField("input_usd_per_mtok", "Set both prices or neither."),
    output_usd_per_mtok: priceField("output_usd_per_mtok"),
  };
}

/** The configured endpoint, settings and estimate for one table model. */
export function TableForm(props: TableFormProps) {
  const { row, on, local, onResetAll, previewError } = props;
  const rows = tableRows(props);
  const eff = row.effective;
  const estimate = rowEstimate(row, local);
  return (
    <div className={`model-config${on ? "" : " model-off"}`}>
      <div className="model-summary">
        <span className="muted">{eff.alias ? `${row.id} · ${row.spec}` : row.spec}</span>
        {!on && <Notice tone="warn">This model is off: it is never routed to, offered or chosen. Turn it on below to use it again.</Notice>}
        {!row.endpoint_configured && <Notice tone="warn">This row names an endpoint that is not configured.</Notice>}
        {estimate.kind === "local" && <span className="muted">Runs locally: {summaryLine(estimate)}.</span>}
      </div>
      <MemoryTable estimate={estimate} updating={false} />
      <SettingsTables groups={groups} rows={rows} onResetAll={onResetAll} previewError={previewError} />
    </div>
  );
}
