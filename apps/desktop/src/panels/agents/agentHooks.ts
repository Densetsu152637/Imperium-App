// The Agents section's state and actions: the open agent form, the daemon calls that save and
// delete agents, and the suggestion counts shown on each row.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type {
  EnvironmentAgent,
  EnvironmentAgentCreated,
  EnvironmentInfo,
  InitiativeState,
  PersistentAgentStatus,
  LocalModelListResult,
  ModelListResult,
  Notification,
  SessionListResult,
} from "@imperium/protocol";

import { type PermissionDraft, agentDraftDirty, nameProblem, nameTaken, notStartedNotice, openSuggestions, permissionsChanged, permissionsOfDraft } from "../../sessions/agents";
import { callGated, wideningCaller } from "../../daemon/userCall";
import { statusOfNotification } from "../../sessions/agentPage";
import { type AgentModels, NO_AGENT_MODELS } from "./AgentModel";

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** The agent form's content. */
export type Draft = {
  id: string | null;
  name: string;
  role: string;
  /** The chosen model; "" for the default. */
  model: string;
  access: PermissionDraft;
  /** The permissions the form opened with: they are sent only when the user changed them. */
  initial: PermissionDraft;
};

/** The section's state; reports to the window when the form opens, changes or closes. */
export function useAgentState(environment: EnvironmentInfo | null, onDraftChange?: (state: { open: boolean; dirty: boolean }) => void) {
  const [draft, setDraft] = useState<Draft | null>(null);
  const [deleting, setDeleting] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** A note that is not an error: the agent was added but is not running yet. */
  const [notice, setNotice] = useState<string | null>(null);
  const agents = environment?.agents ?? [];

  const saved = draft?.id ? (agents.find((agent) => agent.id === draft.id) ?? null) : null;
  const isOpen = draft !== null;
  const dirty = draft !== null && agentDraftDirty(draft, saved);
  useEffect(() => {
    onDraftChange?.({ open: isOpen, dirty });
  }, [isOpen, dirty, onDraftChange]);
  return { draft, setDraft, deleting, setDeleting, busy, setBusy, error, setError, notice, setNotice, agents };
}

/** The section's state. */
export type AgentState = ReturnType<typeof useAgentState>;

/** Open suggestions per agent with initiative on, for the badge on its row. */
export function useAgentSuggestions(client: DaemonClient | null, environment: EnvironmentInfo | null, agents: EnvironmentAgent[]) {
  const [suggestions, setSuggestions] = useState<Record<string, number>>({});
  const environmentId = environment?.id;
  const watched = agents
    .filter((agent) => (agent.initiative ?? "off") !== "off")
    .map((agent) => agent.id)
    .join(",");
  useEffect(() => {
    if (!client || !environmentId || !watched) {
      setSuggestions({});
      return;
    }
    let live = true;
    for (const agent_id of watched.split(",")) {
      client
        .call<InitiativeState>("initiative.get", {
          environment_id: environmentId,
          agent_id,
        })
        .then(
          (state) =>
            live &&
            setSuggestions((all) => ({
              ...all,
              [agent_id]: openSuggestions(state).length,
            })),
        )
        .catch(() => {});
    }
    const stop = client.onNotification((notification: Notification) => {
      if (notification.method !== "initiative.changed") return;
      const state = notification.params as InitiativeState;
      if (live && state.environment_id === environmentId) {
        setSuggestions((all) => ({
          ...all,
          [state.agent_id]: openSuggestions(state).length,
        }));
      }
    });
    return () => {
      live = false;
      stop();
    };
  }, [client, environmentId, watched]);
  return suggestions;
}

/** Each agent's status: as listed, then as each `environments.agent_status` event says. */
export function useAgentStatuses(client: DaemonClient | null, environment: EnvironmentInfo | null) {
  const [changed, setChanged] = useState<{ of: EnvironmentInfo | null; by: Record<string, PersistentAgentStatus> }>({ of: null, by: {} });
  const environmentId = environment?.id;
  // A newly listed environment carries newer statuses than the events before it.
  if (changed.of !== environment) setChanged({ of: environment, by: {} });
  useEffect(() => {
    if (!client || !environmentId) return;
    return client.onNotification((notification: Notification) => {
      const next = statusOfNotification(notification, environmentId);
      if (next) setChanged((all) => ({ of: all.of, by: { ...all.by, [next.agentId]: next.status } }));
    });
  }, [client, environmentId]);
  return (agent: EnvironmentAgent) => (changed.of === environment ? changed.by[agent.id] : undefined) ?? agent.status;
}

/**
 * The models to choose from and what each agent's session runs on; read again when an agent or
 * its session changes. A list that cannot be read is reported, and the form still saves.
 */
export function useAgentModels(client: DaemonClient | null, agents: EnvironmentAgent[]) {
  const [choices, setChoices] = useState<AgentModels>(NO_AGENT_MODELS);
  const [failed, setFailed] = useState<string | null>(null);
  const watched = agents.map((agent) => `${agent.session_id ?? ""}:${agent.model ?? ""}`).join(",");
  useEffect(() => {
    if (!client) return;
    let live = true;
    const load = () =>
      Promise.all([
        client.call<ModelListResult>("models.list"),
        client.call<LocalModelListResult>("models.local"),
        client.call<SessionListResult>("sessions.list"),
      ]).then(
        ([table, local, listed]) => {
          if (!live) return;
          setFailed(null);
          setChoices({
            models: table.models,
            local: local.models,
            defaultModel: local.default_model,
            sessionModels: Object.fromEntries(
              listed.sessions.flatMap((session) => (session.model ? [[session.session_id, session.model]] : [])),
            ),
          });
        },
        (failure) => live && setFailed(`Could not load the models: ${message(failure)}`),
      );
    void load();
    const stop = client.onNotification((notification: Notification) => {
      if (notification.method === "session.updated") void load();
    });
    return () => {
      live = false;
      stop();
    };
  }, [client, watched]);
  return { choices, failed };
}

/** Saving and deleting agents; each is its own daemon call that applies at once. */
export function useAgentActions(client: DaemonClient | null, environment: EnvironmentInfo | null, s: AgentState) {
  const { draft, agents, setBusy, setError, setNotice, setDraft, setDeleting } = s;
  const run = async (work: (client: DaemonClient, environmentId: string) => Promise<unknown>) => {
    if (!client || !environment) return false;
    setBusy(true);
    setError(null);
    try {
      await work(client, environment.id);
      return true;
    } catch (failure) {
      setError(message(failure));
      return false;
    } finally {
      setBusy(false);
    }
  };

  const save = async () => {
    if (!draft) return;
    // Only spaces at the edges are dropped: a separator or a control there is refused, as the
    // daemon refuses it, not quietly trimmed.
    const name = draft.name.replace(/^ +| +$/g, "");
    const problem = nameProblem(name);
    if (problem) {
      setError(problem);
      return;
    }
    if (nameTaken(agents, name, draft.id ?? undefined)) {
      setError(`This environment already has an agent named “${name}”.`);
      return;
    }
    setNotice(null);
    const permissions = permissionsChanged(draft.initial, draft.access) ? permissionsOfDraft(draft.access) : undefined;
    // Sent only when changed: "" goes back to the default model.
    const saved = agents.find((agent) => agent.id === draft.id)?.model ?? "";
    const model = draft.model === saved ? undefined : draft.model;
    const outcome: { created: EnvironmentAgentCreated | null; saved: boolean } = { created: null, saved: false };
    const done = await run(async (c, environment_id) => {
      if (draft.id === null) {
        outcome.created = await wideningCaller(c).call<EnvironmentAgentCreated>("environments.agent_create", {
          environment_id,
          name,
          role: draft.role.trim(),
          permissions,
          model,
        });
      } else {
        outcome.created = await wideningCaller(c).call<EnvironmentAgentCreated>("environments.agent_update", {
          environment_id,
          agent_id: draft.id,
          name,
          role: draft.role.trim(),
          permissions,
          model,
        });
        outcome.saved = true;
      }
    });
    if (done) {
      setDraft(null);
      setNotice(notStartedNotice(outcome.created, outcome.saved ? "was saved" : "was added"));
    }
  };

  const remove = async (agent: EnvironmentAgent) => {
    const done = await run((c, environment_id) =>
      callGated(c, "environments.agent_delete", {
        environment_id,
        agent_id: agent.id,
      }),
    );
    if (done) setDeleting(null);
  };

  const open = (next: Draft) => {
    setError(null);
    setDraft(next);
  };
  return { save, remove, open };
}
