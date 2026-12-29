// An agent's model: the form's select over the composer's model list, and the badge on the
// agent's row saying which model it runs on. Imports carry their extensions so the component
// test can load this module (test/agentModel.test.ts).

import { errorMessage } from "../../shared/errorMessage.ts";
import type { LocalModelListResult, LocalModelRow, ModelListResult, ModelRow, SessionListResult } from "@imperium/protocol";
import { Badge, Field, Select, type SelectOption } from "@imperium/ui";

import type { ModelMarks } from "../../models/modelPrefs.ts";
import { currentOption, localSpec, modelOptions } from "../../models/modelOptions.ts";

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

/** Resolve badges against the same unmarked options once per list, retaining the first alias. */
export function agentModelLabels({ models, local }: AgentModels): (spec: string) => string {
  const labels = new Map<string, string>();
  for (const { value, label } of modelOptions(models, local, null)) {
    if (!labels.has(value)) labels.set(value, label);
  }
  return (spec) => labels.get(spec) ?? currentOption(models, local, spec)?.label ?? spec;
}

const defaultLabel = (choices: AgentModels, labelOf?: (spec: string) => string): string => {
  const spec = agentModelSpec(choices, choices.defaultModel);
  if (!spec) return "Default model";
  const resolve = labelOf ?? agentModelLabels(choices);
  return `Default model (${resolve(spec)})`;
};

type Read = <T>(method: string) => Promise<T>;

/**
 * Reads the three lists the form and rows need. A list that cannot be read keeps what `previous`
 * had and is named in `failed`; the others are still offered.
 */
export async function readAgentModels(call: Read, previous: AgentModels): Promise<{ choices: AgentModels; failed: string | null }> {
  const [table, local, listed] = await Promise.allSettled([
    call<ModelListResult>("models.list"),
    call<LocalModelListResult>("models.local"),
    call<SessionListResult>("session.list"),
  ]);
  const choices = { ...previous };
  if (table.status === "fulfilled") choices.models = table.value.models;
  if (local.status === "fulfilled") {
    choices.local = local.value.models;
    choices.defaultModel = local.value.default_model;
  }
  if (listed.status === "fulfilled") {
    choices.sessionModels = Object.fromEntries(
      listed.value.sessions.flatMap((session) => (session.model ? [[session.session_id, session.model]] : [])),
    );
  }
  const missing = (
    [
      [table, "the hosted models"],
      [local, "the local models"],
      [listed, "the models that running agents are on"],
    ] as const
  ).flatMap(([result, what]) =>
    result.status === "rejected"
      ? [`Could not load ${what}: ${errorMessage(result.reason)}`]
      : [],
  );
  return { choices, failed: missing.join(". ") || null };
}

/** The composer's options under "On this computer" and "Hosted", each in the order it came in. */
function byPlace({ models, local }: AgentModels, options: SelectOption[]): SelectOption[] {
  const here = new Set([...local.map(localSpec), ...models.filter((row) => row.location === "local").map((row) => row.spec)]);
  const hosted = new Set(models.filter((row) => row.location !== "local").map((row) => row.spec));
  const group = (name: string, of: Set<string>) =>
    options.filter((option) => of.has(option.value)).map((option) => ({ ...option, group: name }));
  // A saved name no list knows stays as it is, above both headings.
  const unknown = options.filter((option) => !here.has(option.value) && !hosted.has(option.value));
  return [...unknown, ...group("On this computer", here), ...group("Hosted", hosted)];
}

/** The form's choices: the default first, then the composer's list by where each model runs. */
export function agentModelOptions(choices: AgentModels, value: string, marks?: ModelMarks): SelectOption[] {
  const current = agentModelSpec(choices, value) || null;
  return [
    {
      value: "",
      label: defaultLabel(choices),
      description:
        "A new agent starts on the default model. A running conversation keeps its model; if that one is removed, the default takes over only when both are local or both hosted.",
    },
    ...byPlace(choices, modelOptions(choices.models, choices.local, current, marks, true)),
  ];
}

type RowAgent = { model?: string; session_id: string | null; start_error?: string };

/**
 * The model an agent runs on, for its row: what a running agent's session is on (it may have
 * been switched in the session footer), else the agent's own choice, else the default.
 */
export function effectiveModelLabel(choices: AgentModels, agent: RowAgent, labelOf = agentModelLabels(choices)): string {
  const chosen = agentModelSpec(choices, agent.model);
  const running = agent.session_id && !agent.start_error ? choices.sessionModels[agent.session_id] : undefined;
  // Without a choice of its own, running the default still reads as the default.
  if (running && (chosen || running !== agentModelSpec(choices, choices.defaultModel))) {
    return labelOf(running);
  }
  return chosen ? labelOf(chosen) : defaultLabel(choices, labelOf);
}

/** The form's model field. */
export function AgentModelField({
  value,
  choices,
  marks,
  onChange,
  onReach,
}: {
  value: string;
  choices: AgentModels;
  marks?: ModelMarks;
  onChange: (model: string) => void;
  /** The field was reached (focus or pointer): the lists are read again. */
  onReach?: () => void;
}) {
  return (
    <div onFocus={onReach} onPointerDown={onReach}>
      <Field label="Model" hint="A change applies from the agent's next turn and keeps its conversation.">
        <Select value={agentModelSpec(choices, value)} options={agentModelOptions(choices, value, marks)} onChange={onChange} />
      </Field>
    </div>
  );
}

/** The badge on an agent's row. */
export function AgentModelBadge({ agent, choices, labelOf }: { agent: RowAgent; choices: AgentModels; labelOf?: (spec: string) => string }) {
  return <Badge title="The model this agent runs on">{effectiveModelLabel(choices, agent, labelOf)}</Badge>;
}
