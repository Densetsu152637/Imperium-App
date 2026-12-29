// The Agents section's list: one row per agent with its badges, Edit and Delete.

import { useMemo } from "react";
import { Bot, Pencil, Plus, Trash } from "lucide-react";
import type { EnvironmentAgent, PersistentAgentStatus } from "@imperium/protocol";

import { Badge, EmptyState, Notice, InfoTip, Tooltip } from "@imperium/ui";
import { IconButton } from "../../components/IconButton.tsx";
import { Row } from "../../components/SettingsRow.tsx";
import { describePermissions, suggestionsLabel } from "../../sessions/agents.ts";
import { agentDraftOf } from "../../sessions/agentForm.ts";
import { type AgentModels, AgentModelBadge, agentModelLabels } from "./AgentModel.tsx";
import type { Draft } from "./agentHooks.ts";
import { AgentStatusDisplay } from "./AgentStatusDisplay.tsx";

/** What a row shows and does. */
interface AgentRowProps {
  agent: EnvironmentAgent;
  models: AgentModels;
  labelOf?: (spec: string) => string;
  suggestions: number;
  deleting: boolean;
  busy: boolean;
  disabled?: boolean;
  onDeleting: (id: string | null) => void;
  onRemove: (agent: EnvironmentAgent) => void;
  onEdit: (draft: Draft) => void;
  status: PersistentAgentStatus | undefined;
  onShow: (agentId: string) => void;
  onOpenSession?: (sessionId: string) => void;
}

/** One agent's row: name, role, badges, and its edit and delete tools (or the delete question). */
export function AgentRow({ agent, models, labelOf, suggestions, deleting, busy, disabled, onDeleting, onRemove, onEdit, status, onShow, onOpenSession }: AgentRowProps) {
  return (
    <li className="environment-list-row">
      <Tooltip text={`Open ${agent.name}'s page`}>
        <button type="button" className="agent-name" onClick={() => onShow(agent.id)}>
          {agent.name}
        </button>
      </Tooltip>
      <AgentStatusDisplay status={agent.start_error ? { state: "not_running", reason: agent.start_error } : status} />
      {onOpenSession && (
        <button type="button" disabled={!agent.session_id} onClick={() => agent.session_id && onOpenSession(agent.session_id)}>
          Open chat
        </button>
      )}
      <span className="muted agent-role" title={agent.role}>
        {agent.role || "No role set"}
      </span>
      <AgentModelBadge agent={agent} choices={models} labelOf={labelOf} />
      {describePermissions(agent.permissions) && (
        <>
          <Badge>{describePermissions(agent.permissions)}</Badge>
          <InfoTip label={`About ${agent.name}: permissions`}>This agent can only use what its permissions allow, on top of the environment's own.</InfoTip>
        </>
      )}
      {(agent.initiative ?? "off") !== "off" && (
        <>
          <Badge>Initiative: {agent.initiative}</Badge>
          <InfoTip label={`About ${agent.name}: initiative`}>What the agent does on its own when idle.</InfoTip>
        </>
      )}
      {suggestionsLabel(suggestions) && (
        <>
          <Badge tone="accent">{suggestionsLabel(suggestions)}</Badge>
          <InfoTip label={`About ${agent.name}: suggestions`}>Suggestions waiting for you: open Edit to start or dismiss them.</InfoTip>
        </>
      )}
      {!agent.session_id && (
        <>
          <span className="muted">not running</span>
          <InfoTip label={`About ${agent.name}: not running`}>The agent is not running yet; it starts once the environment can run it.</InfoTip>
        </>
      )}
      {deleting ? (
        <span className="environment-delete-confirm" role="group" aria-label={`Delete ${agent.name}`}>
          <span>Delete? Its history is archived.</span>
          <button
            type="button"
            className="danger small"
            disabled={busy}
            onClick={() => onRemove(agent)}
            autoFocus
          >
            Delete
          </button>
          <button type="button" className="small" onClick={() => onDeleting(null)}>
            Keep
          </button>
        </span>
      ) : (
        <>
          <IconButton
            icon={Pencil}
            size="sm"
            label={`Edit ${agent.name}`}
            tooltip="Rename, or change the role, permissions or initiative"
            disabled={disabled || busy}
            onClick={() =>
              onEdit(agentDraftOf(agent))
            }
          />
          <IconButton
            icon={Trash}
            size="sm"
            label={`Delete ${agent.name}`}
            tooltip="Delete the agent (its session is archived)"
            disabled={disabled || busy}
            onClick={() => onDeleting(agent.id)}
          />
        </>
      )}
    </li>
  );
}

/** What the list shows and does. */
interface AgentListProps {
  agents: EnvironmentAgent[];
  models: AgentModels;
  suggestions: Record<string, number>;
  deleting: string | null;
  busy: boolean;
  disabled?: boolean;
  error: string | null;
  notice: string | null;
  onDeleting: (id: string | null) => void;
  onRemove: (agent: EnvironmentAgent) => void;
  onOpen: (draft: Draft) => void;
  statusOf: (agent: EnvironmentAgent) => PersistentAgentStatus | undefined;
  onShow: (agentId: string) => void;
  onOpenSession?: (sessionId: string) => void;
}

/** The agents of the environment, with Add agent above. */
export function AgentList({ agents, models, suggestions, deleting, busy, disabled, error, notice, onDeleting, onRemove, onOpen, statusOf, onShow, onOpenSession }: AgentListProps) {
  const labelOf = useMemo(() => agentModelLabels(models), [models]);
  return (
    <>
      <Row
        label="Agents"
        description="Persistent agents are sessions that keep their conversation across days. An environment has none until you add one."
      >
        <button
          type="button"
          onClick={() =>
            onOpen(agentDraftOf(null))
          }
          disabled={disabled || busy}
          title="Add a persistent agent"
        >
          <Plus aria-hidden="true" /> Add agent
        </button>
      </Row>
      {agents.length > 0 ? (
        <ul className="environment-list" aria-label="Agents">
          {agents.map((agent) => (
            <AgentRow
              key={agent.id}
              agent={agent}
              models={models}
              labelOf={labelOf}
              suggestions={suggestions[agent.id] ?? 0}
              deleting={deleting === agent.id}
              busy={busy}
              disabled={disabled}
              onDeleting={onDeleting}
              onRemove={onRemove}
              onEdit={onOpen}
              status={statusOf(agent)}
              onShow={onShow}
              onOpenSession={onOpenSession}
            />
          ))}
        </ul>
      ) : (
        <EmptyState
          icon={Bot}
          title="No agents"
          body="Add one to get an assistant for this environment that keeps its conversation."
        />
      )}
      {notice && <Notice tone="info">{notice}</Notice>}
      {error && <Notice tone="danger">{error}</Notice>}
    </>
  );
}
