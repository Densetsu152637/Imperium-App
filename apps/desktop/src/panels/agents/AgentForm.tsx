// The Agents section's form, the same to add and to edit an agent; only Save sends anything, and
// leaving with changes asks first.

import { ChevronLeft } from "lucide-react";
import type { DaemonClient } from "@imperium/client";
import type { EnvironmentAgent } from "@imperium/protocol";

import { Notice, useConfirm } from "@imperium/ui";
import { Field } from "../../components/Field.tsx";
import { Select } from "../../components/Select.tsx";
import { Row } from "../../components/SettingsRow.tsx";
import { Switch } from "../../components/Switch.tsx";
import { AgentInitiative } from "../AgentInitiative.tsx";
import type { ModelMarks } from "../../models/modelPrefs.ts";
import { type AgentModels, AgentModelField } from "./AgentModel.tsx";
import type { Draft } from "./agentHooks.ts";
import { AccessPicker, FirstTaskField, FolderWarning, RunSettingsFields } from "./AgentFields.tsx";
import { useAgentFormOptions } from "./agentFormOptions.ts";
import { agentDraftDirty } from "../../sessions/agents.ts";
import { ROLE_TEMPLATES } from "../../sessions/agentForm.ts";

/** What the form shows and does. */
interface AgentFormProps {
  draft: Draft;
  onDraft: (draft: Draft | null) => void;
  /** The saved agent being edited, or null for a new one. */
  editing: EnvironmentAgent | null;
  busy: boolean;
  error: string | null;
  /** The composer's models, and the user's marks on them. */
  models: AgentModels;
  onReachModels?: () => void;
  modelMarks?: ModelMarks;
  environmentId: string;
  /** The environment's folders. */
  folders: string[];
  client: DaemonClient | null;
  disabled?: boolean;
  onSave: () => void;
  onOpenSession?: (sessionId: string) => void;
}

/** The form of one agent: add, or edit with its initiative. */
export function AgentForm({ draft, onDraft, editing, busy, error, models, modelMarks, environmentId, client, folders, disabled, onSave, onOpenSession, onReachModels }: AgentFormProps) {
  const options = useAgentFormOptions(client, environmentId);
  const [confirmDialog, confirm] = useConfirm();
  const dirty = agentDraftDirty(draft, editing);
  /** Runs `leave`, which loses the form, after asking about unsaved changes. */
  const guard = (leave: () => void) => {
    if (!dirty) return leave();
    void confirm({
      title: "Discard changes?",
      body: "This agent's unsaved changes will be lost.",
      confirmLabel: "Discard changes",
      cancelLabel: "Keep editing",
    }).then((discard) => {
      if (discard) leave();
    });
  };
  return (
    <>
      <Row
        label={draft.id === null ? "New agent" : `Edit ${editing?.name ?? draft.name}`}
        description="Every field applies when you save the agent (Ctrl+S), not with the environment's Save."
      >
        <button type="button" onClick={() => guard(() => onDraft(null))} disabled={busy}>
          <ChevronLeft aria-hidden="true" /> Back to agents
        </button>
      </Row>
      {confirmDialog}
      {error && <Notice tone="danger">{error}</Notice>}
      <Field label="Name" hint="At most 60 characters; unique in this environment.">
        <input
          type="text"
          value={draft.name}
          placeholder="Planner"
          autoFocus
          onChange={(event) => onDraft({ ...draft, name: event.target.value })}
        />
      </Field>
      <Field
        label="Role"
        hint="What this agent is for, for example: keep the roadmap current and critique open designs."
      >
        <textarea
          value={draft.role}
          rows={3}
          onChange={(event) => onDraft({ ...draft, role: event.target.value })}
        />
      </Field>
      <Field label="Role template" hint={draft.role.trim() ? "Clear the role to use a template." : "Fills the role, which you can then change."}>
        <Select
          value=""
          disabled={draft.role.trim() !== ""}
          options={[{ value: "", label: "Choose a template" }, ...ROLE_TEMPLATES.map(({ id, label }) => ({ value: id, label }))]}
          onChange={(id) => onDraft({ ...draft, role: ROLE_TEMPLATES.find((template) => template.id === id)?.role ?? draft.role })}
        />
      </Field>
      <AgentModelField
        value={draft.model}
        choices={models}
        marks={modelMarks}
        onReach={onReachModels}
        onChange={(model) => onDraft({ ...draft, model })}
      />
      <RunSettingsFields draft={draft} onDraft={onDraft} global={options.global} />
      <p className="muted environment-hint">
        Permissions only narrow what this environment already allows; its permission mode and safety checks still
        apply. They also bind the sessions this agent starts.
      </p>
      <Row
        label="Local files only"
        description="No web, browser, search, MCP, plugin or command tools; files stay inside this environment’s folders and the agent’s scratch folder."
      >
        <Switch
          label="Local files only"
          checked={draft.access.localOnly}
          onChange={(localOnly) => onDraft({ ...draft, access: { ...draft.access, localOnly } })}
        />
      </Row>
      <AccessPicker
        label="MCP servers"
        access={draft.access.mcp}
        names={draft.access.mcpNames}
        installed={options.mcp}
        disabled={draft.access.localOnly}
        onAccess={(mcp) => onDraft({ ...draft, access: { ...draft.access, mcp } })}
        onNames={(mcpNames) => onDraft({ ...draft, access: { ...draft.access, mcpNames } })}
      />
      <AccessPicker
        label="Plugins"
        access={draft.access.plugins}
        names={draft.access.pluginNames}
        installed={options.plugins}
        disabled={draft.access.localOnly}
        onAccess={(plugins) => onDraft({ ...draft, access: { ...draft.access, plugins } })}
        onNames={(pluginNames) => onDraft({ ...draft, access: { ...draft.access, pluginNames } })}
      />
      {draft.id === null && <FirstTaskField value={draft.firstTask} onChange={(firstTask) => onDraft({ ...draft, firstTask })} />}
      {draft.id === null && <FolderWarning folders={folders} missing={options.missingFolders} />}
      <div className="environment-actions">
        <button type="button" onClick={() => guard(() => onDraft(null))} disabled={busy}>
          Cancel
        </button>
        <button type="button" className="primary" disabled={busy || !draft.name.trim()} onClick={() => onSave()}>
          {draft.id === null ? "Add" : "Save agent"}
        </button>
      </div>
      {editing && (
        <AgentInitiative
          environmentId={environmentId}
          agent={editing}
          client={client}
          disabled={disabled}
          onOpenSession={onOpenSession}
          guard={guard}
        />
      )}
    </>
  );
}
