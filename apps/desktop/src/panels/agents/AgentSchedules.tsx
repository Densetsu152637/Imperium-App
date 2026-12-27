// The recurring work of one persistent agent, on its page: the scheduled tasks that send it a
// prompt, with the last run's outcome, and a form to add one.

import { useCallback, useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { EnvironmentAgent, ScheduleListResult, ScheduleRow, ScheduleTaskFields } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { wideningCaller } from "../../daemon/userCall";

/** The stored tasks for the agent's id, and the `[[schedules]]` entries that name its id or name. */
export function schedulesFor(rows: ScheduleRow[], agent: Pick<EnvironmentAgent, "id" | "name">): ScheduleRow[] {
  const name = agent.name.trim().toLowerCase();
  return rows.filter((row) => {
    const to = row.task?.to_agent;
    if (!to) return false;
    if (row.origin !== "config") return to === agent.id;
    // An entry may name its environment by id or by name, so only the agent is matched.
    return to === agent.id || to.trim().toLowerCase() === name;
  });
}

/** What the last run did, in words. */
export function lastRunText(row: ScheduleRow): string {
  if (!row.last_run) return "never run";
  const at = new Date(row.last_run).toLocaleString();
  if (row.last_outcome === "held") return `held ${at}`;
  if (row.last_outcome === "not_delivered") return `not delivered ${at}: ${row.last_outcome_reason ?? "no reason"}`;
  return `${row.last_ok ? "ok" : "failed"} ${at}`;
}

/** The task a new row of the form stores: it says nothing the agent's own settings decide. */
export function newAgentTask(agent: Pick<EnvironmentAgent, "id">, environmentId: string, name: string, prompt: string, every: string): { task: ScheduleTaskFields } {
  return {
    task: {
      name: name.trim(),
      prompt: prompt.trim(),
      environment: environmentId,
      to_agent: agent.id,
      triggers: [{ kind: "every", interval: every.trim() }],
    },
  };
}

export function AgentSchedulesView({
  rows,
  disabled,
  error,
  onAdd,
  onRemove,
}: {
  rows: ScheduleRow[];
  disabled?: boolean;
  error: string | null;
  onAdd: (name: string, prompt: string, every: string) => void;
  onRemove: (id: string) => void;
}) {
  const [name, setName] = useState("");
  const [prompt, setPrompt] = useState("");
  const [every, setEvery] = useState("1d");
  return (
    <section aria-label="Scheduled work">
      <h4>Scheduled work</h4>
      {error && <Notice tone="danger">{error}</Notice>}
      {rows.length === 0 ? (
        <p className="muted">No scheduled work.</p>
      ) : (
        <ul>
          {rows.map((row) => (
            <li key={row.id}>
              <span>{row.name ?? row.id}</span> <span className="muted">{row.trigger}</span> <span>{lastRunText(row)}</span>
              {row.problem && <span className="muted"> {row.problem}</span>}
              {row.origin === "config" ? (
                <span className="muted"> set in the configuration file</span>
              ) : (
                <button type="button" disabled={disabled} onClick={() => onRemove(row.id)}>
                  Remove
                </button>
              )}
            </li>
          ))}
        </ul>
      )}
      <form
        onSubmit={(event) => {
          event.preventDefault();
          onAdd(name, prompt, every);
        }}
      >
        <label>
          Name
          <input value={name} onChange={(event) => setName(event.currentTarget.value)} />
        </label>
        <label>
          Prompt
          <textarea value={prompt} onChange={(event) => setPrompt(event.currentTarget.value)} />
        </label>
        <label>
          Every
          <input value={every} onChange={(event) => setEvery(event.currentTarget.value)} />
        </label>
        <button type="submit" disabled={disabled || !name.trim() || !prompt.trim() || !every.trim()}>
          Add scheduled work
        </button>
      </form>
    </section>
  );
}

export function AgentSchedules({
  client,
  environmentId,
  agent,
  disabled,
}: {
  client: DaemonClient | null;
  environmentId: string;
  agent: EnvironmentAgent;
  disabled?: boolean;
}) {
  const [rows, setRows] = useState<ScheduleRow[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const report = (failure: unknown) => setError(failure instanceof Error ? failure.message : String(failure));
  const load = useCallback(async () => {
    if (!client) return;
    const listed = await client.call<ScheduleListResult>("schedules.list", {});
    setRows(listed.schedules);
  }, [client]);
  useEffect(() => {
    void load().catch(report);
  }, [load]);
  const change = (method: string, params: unknown) => {
    if (!client) return;
    setBusy(true);
    setError(null);
    void wideningCaller(client)
      .call(method, params)
      .then(load)
      .catch(report)
      .finally(() => setBusy(false));
  };
  return (
    <AgentSchedulesView
      rows={schedulesFor(rows, agent)}
      disabled={disabled || busy}
      error={error}
      onAdd={(name, prompt, every) => change("schedules.create", newAgentTask(agent, environmentId, name, prompt, every))}
      onRemove={(id) => change("schedules.delete", { id })}
    />
  );
}
