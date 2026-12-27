// The live tree of a workflow run: `workflows.get` gives the tree, `workflow.event` moves it on.
// Phase, label and log text is untrusted: it is cut here and only ever shown as plain text.

import type { WorkflowAgent, WorkflowEventParams, WorkflowRun, WorkflowStatus } from "@imperium/protocol";

/** The most characters of one of a program's texts that are shown. */
export const TEXT_CHARS = 200;
/** The most log lines kept. */
const MAX_LOGS = 50;

export type WorkflowView = { run: WorkflowRun; logs: string[] };

const KNOWN: ReadonlySet<string> = new Set<WorkflowStatus>(["queued", "running", "completed", "failed", "stopped", "budget_exceeded"]);

export const cut = (text: string): string => (text.length > TEXT_CHARS ? `${text.slice(0, TEXT_CHARS)}…` : text);

/** Whether `event` cannot be applied because one before it was missed. */
export const missedEvents = (view: WorkflowView, event: WorkflowEventParams): boolean => event.seq > view.run.last_seq + 1;

function mapAgent(run: WorkflowRun, id: string, change: (agent: WorkflowAgent) => WorkflowAgent): WorkflowRun {
  return {
    ...run,
    phases: run.phases.map((phase) => ({ ...phase, agents: phase.agents.map((agent) => (agent.agent_id === id ? change(agent) : agent)) })),
  };
}

/** `view` after `event`. An event already included is ignored; so is one of an unknown kind. */
export function applyWorkflowEvent(view: WorkflowView, event: WorkflowEventParams): WorkflowView {
  if (event.seq <= view.run.last_seq) return view;
  let { run, logs } = view;
  switch (event.type) {
    case "phase":
      run = { ...run, phases: [...run.phases, { name: event.name, agents: [] }] };
      break;
    case "run_started":
      run = { ...run, status: "running" };
      break;
    case "log":
      logs = [...logs, cut(event.text)].slice(-MAX_LOGS);
      break;
    case "agent_queued": {
      const known = run.phases.some((phase) => phase.agents.some((agent) => agent.agent_id === event.agent_id));
      if (known) {
        run = mapAgent(run, event.agent_id, (agent) => ({ ...agent, label: event.label, status: "queued" }));
        break;
      }
      const agent: WorkflowAgent = { agent_id: event.agent_id, label: event.label, profile: event.profile, status: "queued", tokens: 0 };
      const phases = run.phases.length > 0 ? run.phases : [{ name: "run", agents: [] }];
      run = { ...run, phases: phases.map((phase, index) => (index === phases.length - 1 ? { ...phase, agents: [...phase.agents, agent] } : phase)) };
      break;
    }
    case "agent_started":
      run = mapAgent(run, event.agent_id, (agent) => ({ ...agent, status: "running", model: event.model }));
      break;
    case "agent_finished":
      run = mapAgent(run, event.agent_id, (agent) => ({
        ...agent,
        status: KNOWN.has(event.status) ? event.status : agent.status,
        tokens: event.tokens,
        cost_usd: event.cost_usd,
      }));
      break;
    case "run_finished":
      if (KNOWN.has(event.status)) run = { ...run, status: event.status };
      break;
    default:
      break;
  }
  return { run: { ...run, last_seq: event.seq }, logs };
}

/** `view` after `events`, taken in `seq` order. */
export const applyWorkflowEvents = (view: WorkflowView, events: WorkflowEventParams[]): WorkflowView =>
  [...events].sort((a, b) => a.seq - b.seq).reduce(applyWorkflowEvent, view);

/** What a row says of an agent's state. */
export function agentState(agent: WorkflowAgent): string {
  if (agent.status === "queued" && agent.label.includes("waiting for lease: ")) return "waiting for lease";
  return KNOWN.has(agent.status) ? agent.status.replace("_", " ") : "unknown";
}

/** The status mark's class, as the Agents panel has them. */
export function dotStatus(status: WorkflowStatus): "running" | "finished" | "failed" | "paused" {
  if (status === "running") return "running";
  if (status === "completed") return "finished";
  return status === "failed" || status === "budget_exceeded" ? "failed" : "paused";
}

/** Tokens and agents used, against the run's caps. */
export function budgetUsed(run: WorkflowRun): string {
  const agents = run.phases.flatMap((phase) => phase.agents);
  const tokens = agents.reduce((sum, agent) => sum + agent.tokens, 0);
  const of = (cap: number | undefined) => (cap === undefined ? "" : ` of ${cap.toLocaleString("en-US")}`);
  return `${tokens.toLocaleString("en-US")}${of(run.limits.budget_tokens)} tokens · ${agents.length}${of(run.limits.max_agents)} agents`;
}

export const isLiveRun = (run: WorkflowRun): boolean => run.status === "running" || run.status === "queued";
