// The persistent agents of an environment, in its window's Agents section: a compact list (name,
// role, limits), and an edit view for one agent (add, rename, change the role or permissions, set
// its initiative, model) that replaces the list until saved or cancelled. A new environment has none. An
// agent's permissions only narrow what the environment allows: MCP servers and plugins (all, none
// or named) and a local-files-only lock. Each action is its own daemon call and applies at once;
// the daemon announces the changed environment (`environments.changed`), which redraws the list.

import { Plus } from "lucide-react";
import { useImperativeHandle, type Ref } from "react";

import type { EnvironmentInfo } from "@imperium/protocol";

import { Row } from "../components/SettingsRow";
import type { DaemonClient } from "@imperium/client";
import { AgentForm } from "./agents/AgentForm";
import { AgentList } from "./agents/AgentList";
import { useAgentActions, useAgentModels, useAgentState, useAgentSuggestions } from "./agents/agentHooks";
import { useSettings } from "../settings/settings";

type Props = {
  /** The environment to manage the agents of; null while it is being created. */
  environment: EnvironmentInfo | null;
  client: DaemonClient | null;
  disabled?: boolean;
  /** Opens a session the user started from an agent's suggestion. */
  onOpenSession?: (sessionId: string) => void;
  /** Lets the window save the open agent form (Ctrl+S). */
  ref?: Ref<EnvironmentAgentsHandle>;
  /** The agent form was opened, changed or closed: `open` while shown, `dirty` while it holds unsaved changes. */
  onDraftChange?: (state: { open: boolean; dirty: boolean }) => void;
};

export type EnvironmentAgentsHandle = { save: () => void };

/** The agents section: the list, or the form of one agent; a new environment has none yet. */
export function EnvironmentAgents({ environment, client, disabled, onOpenSession, ref, onDraftChange }: Props) {
  const s = useAgentState(environment, onDraftChange);
  const suggestions = useAgentSuggestions(client, environment, s.agents);
  const { choices, failed } = useAgentModels(client, s.agents);
  const { modelMarks } = useSettings();
  const { save, remove, open } = useAgentActions(client, environment, s);
  useImperativeHandle(ref, () => ({ save: () => void save() }));
  const { draft, agents, busy, error, notice, deleting } = s;

  if (!environment) {
    return (
      <Row
        label="Agents"
        description="Persistent agents are always-available sessions that keep their conversation across days. Create the environment first, then add agents here."
      >
        <button type="button" disabled>
          <Plus aria-hidden="true" /> Add agent
        </button>
      </Row>
    );
  }
  if (draft) {
    return (
      <AgentForm
        draft={draft}
        onDraft={s.setDraft}
        editing={draft.id === null ? null : (agents.find((agent) => agent.id === draft.id) ?? null)}
        busy={busy}
        error={error ?? failed}
        models={choices}
        modelMarks={modelMarks}
        environmentId={environment.id}
        client={client}
        disabled={disabled}
        onSave={() => void save()}
        onOpenSession={onOpenSession}
      />
    );
  }
  return (
    <AgentList
      agents={agents}
      models={choices}
      suggestions={suggestions}
      deleting={deleting}
      busy={busy}
      disabled={disabled}
      error={error ?? failed}
      notice={notice}
      onDeleting={s.setDeleting}
      onRemove={(agent) => void remove(agent)}
      onOpen={open}
    />
  );
}
