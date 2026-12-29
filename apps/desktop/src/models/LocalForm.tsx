// The Local models tab: a model's runtime settings, memory and the use switch.

import type { ReactNode } from "react";
import type { LocalModelConfig, ModelConfigResult } from "@imperium/protocol";
import { EXTRA_ARGS_ON_SERVER, FLASH, type LocalDraft } from "./modelConfigDrafts.ts";
import { localEstimate, poolHint } from "./modelMemory.ts";
import { groupedSettings, settingFor, type LocalKey, LOCAL_GROUPS, LOCAL_SETTINGS } from "./modelSettingsTable.ts";
import { Notice } from "@imperium/ui";
import { Select } from "../components/Select.tsx";
import { identityRows, SettingsTables, SettingRow, MemoryTable, UseRow } from "./ConfigParts.tsx";

const groups = groupedSettings(LOCAL_GROUPS, LOCAL_SETTINGS);
const spec = (key: LocalKey) => settingFor(LOCAL_SETTINGS, key);

type LocalFormProps = {
  model: LocalModelConfig;
  /** Ids of the other installed llama.cpp models, the candidates for the draft. */
  draftChoices: string[];
  draft: LocalDraft;
  defaults: ModelConfigResult["defaults"];
  cacheTypes: string[];
  preview: LocalModelConfig | null;
  previewError: string | null;
  /** The estimate is waiting for the daemon's answer to the latest edit. */
  updating: boolean;
  /** The window is connected to a server, which takes no extra arguments from a connection. */
  server?: boolean;
  on: boolean;
  onSwitch: (on: boolean) => void;
  defaultChoice: ReactNode;
  onChange: (patch: Partial<LocalDraft>) => void;
  onResetAll: () => void;
};

function launchFields({ model, draft, onChange }: LocalFormProps) {
  const vllm = model.runtime !== "llamacpp";
  const noVllm = (key: LocalKey): string | undefined => (vllm && spec(key).llamacppOnly ? `Not used by ${model.runtime === "cursus" ? "Cursus" : "vLLM"} models.` : undefined);
  const text = (key: keyof LocalDraft, placeholder: number | null, options: { disabled?: boolean; hint?: ReactNode } = {}) => {
    const setting = spec(key);
    return (
      <SettingRow spec={setting} filled={draft[key] !== ""} onReset={() => onChange({ [key]: "" })} hint={options.hint} unavailable={noVllm(key)}>
        <input
          className="field"
          type="text"
          inputMode="numeric"
          aria-label={setting.label}
          value={draft[key]}
          placeholder={placeholder === null ? "planner decides" : String(placeholder)}
          disabled={options.disabled || noVllm(key) !== undefined}
          onChange={(e) => onChange({ [key]: e.target.value })}
        />
      </SettingRow>
    );
  };
  const select = (key: "cache_type_k" | "cache_type_v" | "flash_attn", values: readonly string[], fallback: string) => {
    const setting = spec(key);
    return (
      <SettingRow spec={setting} filled={draft[key] !== ""} onReset={() => onChange({ [key]: "" })} unavailable={noVllm(key)}>
        <Select
          aria-label={setting.label}
          className="setting-select"
          value={draft[key]}
          disabled={vllm}
          onChange={(value) => onChange({ [key]: value })}
          options={[{ value: "", label: `default (${fallback})` }, ...values.map((value) => ({ value, label: value }))]}
        />
      </SettingRow>
    );
  };
  return { noVllm, text, select };
}

/** Only mixture-of-experts llama.cpp models have expert layers to move into RAM. */
function expertsRow({ model, draft, preview, onChange }: LocalFormProps, unavailable?: string) {
  const vllm = model.runtime !== "llamacpp";
  const eff = model.effective;
  const setting = spec("cpu_moe_layers");
  const dense = !vllm && model.expert_layers == null;
  const mode = draft.cpu_moe_layers === "" || draft.cpu_moe_layers === "off" || draft.cpu_moe_layers === "auto" ? draft.cpu_moe_layers : "layers";
  const inEffect = eff.cpu_moe_layers ?? "auto";
  const resolved = (preview ?? model).cpu_moe_layers;
  return (
    <SettingRow
      key="cpu_moe_layers"
      spec={setting}
      filled={draft.cpu_moe_layers !== ""}
      onReset={() => onChange({ cpu_moe_layers: "" })}
      unavailable={unavailable ?? (dense ? "A dense model: it has no experts to keep in RAM." : undefined)}
      hint={
        dense || vllm
          ? undefined
          : `${model.expert_layers} layers have experts.${resolved != null ? ` With these settings the first ${resolved} keep theirs in RAM.` : ""}`
      }
    >
      <Select
        aria-label={setting.label}
        className="setting-select"
        value={mode}
        disabled={vllm || dense}
        onChange={(value) =>
          onChange({ cpu_moe_layers: value === "layers" ? String(typeof inEffect === "number" && inEffect > 0 ? inEffect : (resolved ?? 1)) : value })
        }
        options={[
          { value: "", label: `default (${inEffect})` },
          { value: "auto", label: "Auto", description: "The fewest that let the rest fit the GPU, moved as the pool changes" },
          { value: "off", label: "Off", description: "Every expert on the GPU" },
          { value: "layers", label: "A number of layers" },
        ]}
      />
      {mode === "layers" && (
        <input
          className="field"
          type="text"
          inputMode="numeric"
          aria-label={`${setting.label}: layers`}
          value={draft.cpu_moe_layers}
          disabled={vllm || dense}
          onChange={(e) => onChange({ cpu_moe_layers: e.target.value })}
        />
      )}
    </SettingRow>
  );
}

function localRows(props: LocalFormProps): Record<LocalKey, ReactNode> {
  const { model, on, onSwitch, defaultChoice, onChange, draft, draftChoices, cacheTypes, defaults, server = false } = props;
  const { noVllm, text, select } = launchFields(props);
  const eff = model.effective;
  const vllm = model.runtime !== "llamacpp";
  const draftOff = vllm || draft.draft_model.trim() === "";
  const draftOptions = { disabled: draftOff, hint: draftOff && !vllm ? "Needs a draft model." : undefined };
  return {
    enabled: <UseRow key="enabled" spec={spec("enabled")} on={on} onSwitch={onSwitch} defaultChoice={defaultChoice} />,
    ...identityRows({
      draft, onChange, alias: spec("alias"), card: spec("card"),
      hint: `Empty shows the id (${model.id}).`,
      aliasPlaceholder: model.id,
      metadata: model.metadata_card && (
        <details className="model-card-metadata">
          <summary>
            From the model's metadata{" "}
            {draft.card === "" && (
              <button type="button" className="ghost reset" onClick={() => onChange({ card: model.metadata_card })}>
                copy into the card
              </button>
            )}
          </summary>
          <pre className="muted">{model.metadata_card}</pre>
        </details>
      ),
    }),
    context: (
      <SettingRow key="context" spec={spec("context")} filled={draft.context !== ""} onReset={() => onChange({ context: "" })} hint="A number, or auto.">
        <input
          className="field"
          type="text"
          list="model-context-choices"
          aria-label={spec("context").label}
          value={draft.context}
          placeholder={eff.context_auto ? `auto (${eff.context})` : String(eff.context)}
          onChange={(e) => onChange({ context: e.target.value })}
        />
        <datalist id="model-context-choices">
          <option value="auto" />
        </datalist>
      </SettingRow>
    ),
    pool_tokens: text("pool_tokens", eff.pool_fixed ? eff.pool_tokens : null, {
      hint: eff.pool_fixed ? "Fixed: shared by every slot." : poolHint(eff),
    }),
    slots: text("slots", eff.slots),
    cache_type_k: select("cache_type_k", cacheTypes, defaults.cache_type_k),
    cache_type_v: select("cache_type_v", cacheTypes, defaults.cache_type_v),
    flash_attn: select("flash_attn", FLASH, defaults.flash_attn),
    max_gpu_layers: text("max_gpu_layers", eff.max_gpu_layers),
    cpu_moe_layers: expertsRow(props, noVllm("cpu_moe_layers")),
    draft_model: (
      <SettingRow
        key="draft_model"
        spec={spec("draft_model")}
        filled={draft.draft_model !== ""}
        onReset={() => onChange({ draft_model: "" })}
        unavailable={noVllm("draft_model")}
      >
        <input
          className="field"
          type="text"
          list="model-draft-choices"
          aria-label={spec("draft_model").label}
          value={draft.draft_model}
          placeholder="none"
          disabled={vllm}
          onChange={(e) => onChange({ draft_model: e.target.value })}
        />
        <datalist id="model-draft-choices">
          {draftChoices.map((id) => (
            <option key={id} value={id} />
          ))}
        </datalist>
      </SettingRow>
    ),
    draft_max: text("draft_max", null, draftOptions),
    draft_min: text("draft_min", null, draftOptions),
    draft_gpu_layers: text("draft_gpu_layers", null, draftOptions),
    max_wait_s: text("max_wait_s", eff.max_wait_s),
    max_output_tokens: text("max_output_tokens", eff.max_output_tokens),
    extra_args: (
      <SettingRow key="extra_args" spec={spec("extra_args")} filled={draft.extra_args !== ""} onReset={() => onChange({ extra_args: "" })} unavailable={server ? "Set on the server: these arguments start a program there." : undefined}>
        <textarea
          className="field"
          rows={3}
          aria-label={spec("extra_args").label}
          value={draft.extra_args}
          placeholder={eff.extra_args.join("\n")}
          disabled={server}
          onChange={(e) => onChange({ extra_args: e.target.value })}
        />
      </SettingRow>
    ),
  };
}

/** The launch settings and live memory estimate for one local model. */
export function LocalForm(props: LocalFormProps) {
  const { model, preview, draft, server = false, on, updating, previewError, onResetAll } = props;
  const rows = localRows(props);
  const vllm = model.runtime !== "llamacpp";
  const estimate = preview ?? model;
  return (
    <div className={`model-config${on ? "" : " model-off"}`}>
      <div className="model-summary">
        <span className="muted">
          {model.saved.alias ? `${model.id} · ` : ""}
          {model.runtime}
          {model.cpu_lane ? " · CPU lane" : ""}
          {model.context_length ? ` · trained for ${model.context_length.toLocaleString()} tokens` : ""}
          {` · up to ${estimate.effective.context.toLocaleString()} per agent${estimate.effective.context_auto ? " (auto)" : ""}`}
        </span>
        {server && draft.extra_args !== "" && <Notice tone="info">{EXTRA_ARGS_ON_SERVER}</Notice>}
        {!on && <Notice tone="warn">This model is off: it is never routed to, offered or chosen. Turn it on below to use it again.</Notice>}
        {model.reload_pending && <Notice tone="warn">Loaded with other settings; the new ones apply once no session uses it.</Notice>}
        {estimate.effective.pool_clamped && (
          <Notice tone="warn">
            The KV pool does not fit beside the weights on the GPU; it is cut to {estimate.effective.pool_tokens.toLocaleString()} tokens so
            every layer stays on the GPU.
          </Notice>
        )}
        {estimate.draft_in_use && (
          <span className="muted">
            Drafting with {estimate.draft_in_use} (speculative decoding); its memory is in the figures below.
          </span>
        )}
        {estimate.draft_notice && <Notice tone="warn">{estimate.draft_notice}</Notice>}
        {estimate.placement === "partial" && !vllm && (
          <Notice tone="warn">The weights do not fit on the GPU: some layers run on the CPU, which is much slower.</Notice>
        )}
      </div>
      <MemoryTable estimate={localEstimate(estimate)} updating={updating} failed={previewError !== null} />
      <SettingsTables groups={groups} rows={rows} onResetAll={onResetAll} previewError={previewError} />
    </div>
  );
}
