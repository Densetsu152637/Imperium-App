// The agent form's fields beyond name, role and model: initiative, permission mode, effort,
// request expiry, the first task, the tool pickers and the folder warning. Imports carry their
// extensions so the component test can load this module (test/agentForm.test.ts).

import type { Initiative, ToolAccess } from "@imperium/protocol";
import { Field, Notice, Select, type SelectOption } from "@imperium/ui";

import { DONT_ASK_MODE, PERMISSION_MODES, permissionModeLabel } from "../../settings/permissionModes.ts";
import { INITIATIVE_OPTIONS } from "../../sessions/agents.ts";
import { type AgentDraft, MAX_EXPIRY_MINUTES, folderWarning, pickerRows, togglePicked } from "../../sessions/agentForm.ts";

/** The global settings in force, each null until it is known. */
export type GlobalRunSettings = { mode: string | null; effort: string | null; expiry: number | null };

const EFFORTS: SelectOption[] = [
  { value: "low", label: "Low effort" },
  { value: "medium", label: "Medium effort" },
  { value: "high", label: "High effort" },
  { value: "max", label: "Max effort" },
];

const follow = (inForce: string | undefined): SelectOption => ({
  value: "",
  label: inForce ? `Follow the global setting (${inForce})` : "Follow the global setting",
  description: "Changes with the setting, from the agent's next start",
});

export function modeOptions(global: string | null, value: string): SelectOption[] {
  return [
    follow(global ? permissionModeLabel(global) : undefined),
    ...PERMISSION_MODES.map((mode) => ({ ...mode })),
    ...(value === DONT_ASK_MODE.value ? [{ ...DONT_ASK_MODE }] : []),
  ];
}

export function effortOptions(global: string | null): SelectOption[] {
  return [follow(EFFORTS.find((effort) => effort.value === global)?.label), ...EFFORTS];
}

export function RunSettingsFields({
  draft,
  onDraft,
  global,
}: {
  draft: AgentDraft;
  onDraft: (draft: AgentDraft) => void;
  global: GlobalRunSettings;
}) {
  const expiryDefault = global.expiry === null ? "" : global.expiry === 0 ? "never expires" : `${global.expiry} minutes`;
  return (
    <>
      <Field label="Initiative" hint="What the agent does on its own, when the machine and this environment are idle.">
        <Select
          value={draft.initiative}
          options={INITIATIVE_OPTIONS}
          onChange={(value) => onDraft({ ...draft, initiative: value as Initiative })}
        />
      </Field>
      <Field label="Permission mode" hint="The environment's own rules and safety checks still apply.">
        <Select value={draft.mode} options={modeOptions(global.mode, draft.mode)} onChange={(mode) => onDraft({ ...draft, mode })} />
      </Field>
      <Field label="Effort" hint="How hard a model that can reason thinks before answering.">
        <Select value={draft.effort} options={effortOptions(global.effort)} onChange={(effort) => onDraft({ ...draft, effort })} />
      </Field>
      <Field
        label="Request expiry (minutes)"
        hint={`How long a request of a turn nobody is waiting for stays open, up to ${MAX_EXPIRY_MINUTES}.${expiryDefault ? ` Empty uses the setting: ${expiryDefault}.` : ""}`}
      >
        <input
          type="text"
          inputMode="numeric"
          value={draft.expiry}
          placeholder={global.expiry === null ? "Default" : String(global.expiry)}
          onChange={(event) => onDraft({ ...draft, expiry: event.target.value })}
        />
      </Field>
    </>
  );
}

/** One allowlist: all, none, or a choice among the installed names. */
export function AccessPicker({
  label,
  access,
  names,
  installed,
  disabled,
  onAccess,
  onNames,
}: {
  label: string;
  access: ToolAccess;
  names: string;
  /** Null while the daemon's list is not known: the names are then typed. */
  installed: string[] | null;
  disabled: boolean;
  onAccess: (access: ToolAccess) => void;
  onNames: (names: string) => void;
}) {
  const rows = pickerRows(installed ?? [], names);
  return (
    <>
      <Field label={label}>
        <Select
          value={access}
          disabled={disabled}
          options={[
            { value: "all", label: "All the environment allows" },
            { value: "none", label: "None" },
            { value: "named", label: "Only these" },
          ]}
          onChange={(value) => onAccess(value as ToolAccess)}
        />
      </Field>
      {access === "named" && !disabled && installed === null && (
        <Field label={`${label} names`} hint="The installed list is not available. Separated by commas.">
          <input type="text" value={names} onChange={(event) => onNames(event.target.value)} />
        </Field>
      )}
      {access === "named" && !disabled && installed !== null && (
        <fieldset className="agent-picker">
          <legend>{`Installed ${label}`}</legend>
          {rows.length === 0 && <p className="muted">Nothing is installed.</p>}
          {rows.map((row) => (
            <label key={row.name} className="agent-picker-row">
              <input type="checkbox" checked={row.checked} onChange={(event) => onNames(togglePicked(names, row.name, event.target.checked))} />{" "}
              {row.name}
              {row.missing && <span className="muted"> (missing: not installed)</span>}
            </label>
          ))}
        </fieldset>
      )}
    </>
  );
}

export function FolderWarning({ folders, missing }: { folders: string[]; missing: string[] | null }) {
  const warning = folderWarning(folders, missing);
  return warning ? <Notice tone="warn">{warning}</Notice> : null;
}

export function FirstTaskField({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  return (
    <Field label="First task (optional)" hint="Sent as your first message when the agent starts. It waits if the agent cannot start yet.">
      <textarea value={value} rows={3} onChange={(event) => onChange(event.target.value)} />
    </Field>
  );
}
