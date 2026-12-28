// What a persistent agent's page says and does, without React: the words for its status, the daemon
// calls its buttons make, and what its activity record links to.

import type {
  AgentActivityEntry,
  AgentActivityResult,
  AgentPauseResult,
  AgentStatusChanged,
  Notification,
  PersistentAgentState,
  PersistentAgentStatus,
} from "@imperium/protocol";
import type { BadgeTone } from "@imperium/ui";

export const AGENT_STATE_LABELS: Record<PersistentAgentState, { label: string; tone: BadgeTone }> = {
  not_running: { label: "Not running", tone: "neutral" },
  idle: { label: "Idle", tone: "ok" },
  working: { label: "Working", tone: "accent" },
  queued: { label: "Queued", tone: "neutral" },
  waiting_for_you: { label: "Waiting for you", tone: "warn" },
  paused: { label: "Paused", tone: "warn" },
  blocked: { label: "Blocked", tone: "danger" },
  context_blocked: { label: "Context full", tone: "danger" },
  budget_stopped: { label: "Budget reached", tone: "danger" },
};

/** Said before a fresh conversation. */
export const FRESH_EXPLANATION = "The current conversation is archived and an empty one starts. The agent's notes are kept.";

/** How many activity entries the page lists. */
export const ACTIVITY_SHOWN = 50;

type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };
export type AgentRef = { environment_id: string; agent_id: string };

export const pauseAgent = (caller: Caller, agent: AgentRef): Promise<string[]> =>
  caller.call<AgentPauseResult>("environments.agent_pause", agent).then((result) => result.stopped ?? []);

export const resumeAgent = (caller: Caller, agent: AgentRef) => caller.call("environments.agent_resume", agent);

export const restartAgent = (caller: Caller, agent: AgentRef) => caller.call("environments.agent_restart", agent);

export const freshConversation = (caller: Caller, agent: AgentRef, clear_notes: boolean) =>
  caller.call("environments.agent_fresh_conversation", { ...agent, clear_notes });

/** The newest entries first. */
export const agentActivity = (caller: Caller, agent: AgentRef): Promise<AgentActivityEntry[]> =>
  caller
    .call<AgentActivityResult>("environments.agent_activity", agent)
    .then((result) => result.entries.slice(-ACTIVITY_SHOWN).reverse());

/** The status an `environments.agent_status` notification of this environment carries, or null. */
export function statusOfNotification(notification: Notification, environmentId: string): { agentId: string; status: PersistentAgentStatus } | null {
  if (notification.method !== "environments.agent_status") return null;
  const changed = notification.params as AgentStatusChanged;
  return changed.environment_id === environmentId ? { agentId: changed.agent_id, status: changed.status } : null;
}

/** The session an entry links to: one the agent started, or a conversation it archived. */
export const activityLink = (entry: AgentActivityEntry): { sessionId: string; label: string } | null =>
  entry.session_id
    ? { sessionId: entry.session_id, label: entry.kind === "conversation_archived" ? "Open archived conversation" : "Open session" }
    : null;
