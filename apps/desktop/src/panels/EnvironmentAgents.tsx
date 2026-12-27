// The persistent agents of an environment, in its window's Agents section: a compact list (name,
// role, limits), and an edit view for one agent (add, rename, change the role or permissions, set
// its initiative, model) that replaces the list until saved or cancelled. A new environment has none. An
// agent's permissions only narrow what the environment allows: MCP servers and plugins (all, none
// or named) and a local-files-only lock. Each action is its own daemon call and applies at once;
// the daemon announces the changed environment (`environments.changed`), which redraws the list.

import { Plus } from "lucide-react";
import { useImperativeHandle, useState, type Ref } from "react";

import type { EnvironmentInfo } from "@imperium/protocol";

import { Row } from "../components/SettingsRow";
import type { DaemonClient, SessionState } from "@imperium/client";
import { draftOfPermissions } from "../sessions/agents";
import { AgentForm } from "./agents/AgentForm";
import { AgentPage } from "./agents/AgentPage";
import { AgentList } from "./agents/AgentList";
import { useAgentActions, useAgentModels, useAgentState, useAgentStatuses, useAgentSuggestions } from "./agents/agentHooks";
import { useSettings } from "../settings/settings";

type Props = {
  /** The environment to manage the agents of; null while it is being created. */
  environment: EnvironmentInfo | null;
  client: DaemonClient | null;
  disabled?: boolean;
  /** Opens a session the user started from an agent's suggestion. */
  onOpenSession?: (sessionId: string) => void;
  /** An agent's session, for the context list on its page. */
  sessionOf?: (sessionId: string) => SessionState | undefined;
  /** The agent whose page shows first. */
  initialAgent?: string;
  /** Lets the window save the open agent form (Ctrl+S). */
  ref?: Ref<EnvironmentAgentsHandle>;
  /** The agent form was opened, changed or closed: `open` while shown, `dirty` while it holds unsaved changes. */
  onDraftChange?: (state: { open: boolean; dirty: boolean }) => void;
};

export type EnvironmentAgentsHandle = { save: () => void };

/** The agents section: the list, or the form of one agent; a new environment has none yet. */
export function EnvironmentAgents({ environment, client, disabled, onOpenSession, initialAgent, sessionOf, ref, onDraftChange }: Props) {
  const [shown, setShown] = useState<string | null>(initialAgent ?? null);
  const statusOf = useAgentStatuses(client, environment);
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
        <button type="button" disabled title="Create the environment first">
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
  const page = agents.find((agent) => agent.id === shown);
  if (page) {
    return (
      <AgentPage
        key={page.id}
        client={client}
        environmentId={environment.id}
        agent={page}
        session={page.session_id ? sessionOf?.(page.session_id) : undefined}
        status={statusOf(page)}
        disabled={disabled}
        onBack={() => setShown(null)}
        onEdit={() => {
          const access = draftOfPermissions(page.permissions);
          open({ id: page.id, name: page.name, role: page.role, model: page.model ?? "", access, initial: access });
        }}
        onOpenSession={onOpenSession}
      />
    );
  }
  return (
    <AgentList
      agents={agents}
      statusOf={statusOf}
      onShow={setShown}
      onOpenSession={onOpenSession}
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
