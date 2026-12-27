// An agent's model: the form's select over the composer's model list, and the badge on the
// agent's row saying which model it runs on. Imports carry their extensions so the component
// test can load this module (test/agentModel.test.ts).

import type { LocalModelRow, ModelRow } from "@imperium/protocol";
import { Badge, Field, Select, type SelectOption } from "@imperium/ui";

import type { ModelMarks } from "../../models/modelPrefs.ts";
import { localSpec, modelOptions } from "../../models/modelOptions.ts";

/** The models the Agents section chooses from, and what its agents' sessions run on. */
export type AgentModels = {
  models: ModelRow[];
  local: LocalModelRow[];
  /** `models.default` as the daemon applies it; null when none is set. */
  defaultModel: string | null;
  /** The model of each agent's session, by session id. */
  sessionModels: Record<string, string>;
};

export const NO_AGENT_MODELS: AgentModels = { models: [], local: [], defaultModel: null, sessionModels: {} };

/** The spec the list uses for a saved model name (a table id, a spec or an alias); "" for none. */
export function agentModelSpec({ models, local }: AgentModels, name: string | null | undefined): string {
  if (!name) return "";
  const row =
    models.find((candidate) => candidate.id === name || candidate.spec === name) ??
    models.find((candidate) => candidate.alias === name);
  if (row) return row.spec;
  const found = local.find((candidate) => candidate.alias === name || candidate.id === name);
  return found ? localSpec(found) : name;
}

const labelOf = (choices: AgentModels, spec: string): string =>
  modelOptions(choices.models, choices.local, spec, undefined, true).find((option) => option.value === spec)?.label ?? spec;

const defaultLabel = (choices: AgentModels): string => {
  const spec = agentModelSpec(choices, choices.defaultModel);
  return spec ? `Default model (${labelOf(choices, spec)})` : "Default model";
};

/** The form's choices: the default first, then the composer's list. */
export function agentModelOptions(choices: AgentModels, value: string, marks?: ModelMarks): SelectOption[] {
  const current = agentModelSpec(choices, value) || null;
  return [
    {
      value: "",
      label: defaultLabel(choices),
      description:
        "A new agent starts on the default model. A running conversation keeps its model; if that one is removed, the default takes over only when both are local or both hosted.",
    },
    ...modelOptions(choices.models, choices.local, current, marks),
  ];
}

type RowAgent = { model?: string; session_id: string | null; start_error?: string };

/**
 * The model an agent runs on, for its row: what a running agent's session is on (it may have
 * been switched in the session footer), else the agent's own choice, else the default.
 */
export function effectiveModelLabel(choices: AgentModels, agent: RowAgent): string {
  const chosen = agentModelSpec(choices, agent.model);
  const running = agent.session_id && !agent.start_error ? choices.sessionModels[agent.session_id] : undefined;
  // Without a choice of its own, running the default still reads as the default.
  if (running && (chosen || running !== agentModelSpec(choices, choices.defaultModel))) {
    return labelOf(choices, running);
  }
  return chosen ? labelOf(choices, chosen) : defaultLabel(choices);
}

/** The form's model field. */
export function AgentModelField({
  value,
  choices,
  marks,
  onChange,
}: {
  value: string;
  choices: AgentModels;
  marks?: ModelMarks;
  onChange: (model: string) => void;
}) {
  return (
    <Field label="Model" hint="A change applies from the agent's next turn and keeps its conversation.">
      <Select value={agentModelSpec(choices, value)} options={agentModelOptions(choices, value, marks)} onChange={onChange} />
    </Field>
  );
}

/** The badge on an agent's row. */
export function AgentModelBadge({ agent, choices }: { agent: RowAgent; choices: AgentModels }) {
  return <Badge title="The model this agent runs on">{effectiveModelLabel(choices, agent)}</Badge>;
}
