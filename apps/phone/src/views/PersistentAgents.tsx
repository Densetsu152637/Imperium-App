// The computer's persistent agents: what each is doing and what it suggests. Names, reasons and
// suggestions are untrusted, so they are drawn as plain text.

import type { DaemonClient } from "@imperium/client";
import { Badge, EmptyState, Notice } from "@imperium/ui";
import { Bot } from "lucide-react";
import { useCallback, useEffect, useState } from "react";

import { describe } from "../bridge/errors.ts";

export type AgentState = "not_running" | "idle" | "working" | "queued" | "waiting_for_you" | "paused" | "blocked" | "context_blocked" | "budget_stopped";

export type AgentRow = {
  id: string;
  environment_id: string;
  environment_name: string;
  name: string;
  status: AgentState;
  reason: string | null;
  warning: string | null;
  suggestions: { id: string; title: string; reason: string }[];
};

export const STATE_TEXT: Record<AgentState, string> = {
  not_running: "Not running",
  idle: "Idle",
  working: "Working",
  queued: "Queued",
  waiting_for_you: "Waiting for you",
  paused: "Paused",
  blocked: "Blocked",
  context_blocked: "Conversation too long",
  budget_stopped: "Stopped by budget",
};

type Act = (method: string, params: Record<string, string>) => void;

export function AgentList({ agents, approve, resume, onAct }: { agents: AgentRow[]; approve: boolean; resume: boolean; onAct: Act }) {
  if (agents.length === 0) return <EmptyState icon={Bot} title="No agents" body="Persistent agents made on the computer appear here." />;
  return (
    <ul className="list">
      {agents.map((agent) => {
        const ids = { environment_id: agent.environment_id, agent_id: agent.id };
        const paused = agent.status === "paused";
        return (
          <li key={`${agent.environment_id}/${agent.id}`} className="card row">
            <span className="row-title">
              {agent.name} · {agent.environment_name}
            </span>
            <Badge tone="neutral">{STATE_TEXT[agent.status] ?? agent.status}</Badge>
            {agent.reason && <span className="row-detail">{agent.reason}</span>}
            {agent.warning && <span className="row-detail">{agent.warning}</span>}
            {!paused && approve && (
              <button type="button" className="small" onClick={() => onAct("environments.agent_pause", ids)}>
                Pause
              </button>
            )}
            {paused && resume && (
              <button type="button" className="small" onClick={() => onAct("environments.agent_resume", ids)}>
                Resume
              </button>
            )}
            {agent.suggestions.map((suggestion) => (
              <span key={suggestion.id} className="row-detail">
                {suggestion.title}: {suggestion.reason}
                {resume && (
                  <button type="button" className="small" onClick={() => onAct("initiative.start", { ...ids, suggestion_id: suggestion.id })}>
                    Start
                  </button>
                )}
                {approve && (
                  <button type="button" className="small" onClick={() => onAct("initiative.dismiss", { ...ids, suggestion_id: suggestion.id })}>
                    Dismiss
                  </button>
                )}
              </span>
            ))}
          </li>
        );
      })}
    </ul>
  );
}

export function Agents({ client, scopes }: { client: DaemonClient | null; scopes: readonly string[] }) {
  const [agents, setAgents] = useState<AgentRow[] | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const load = useCallback(async () => {
    if (!client) return;
    setAgents((await client.call<{ agents: AgentRow[] }>("agents.status_list", {})).agents);
  }, [client]);
  useEffect(() => {
    load().catch((error: unknown) => setFailure(describe(error)));
  }, [load]);
  const act: Act = (method, params) => {
    if (!client) return;
    setFailure(null);
    client
      .call(method, params)
      .then(load)
      .catch((error: unknown) => setFailure(describe(error)));
  };
  return (
    <>
      {failure !== null && (
        <Notice tone="danger" title="That did not work">
          {failure}
        </Notice>
      )}
      {agents && <AgentList agents={agents} approve={scopes.includes("approve")} resume={scopes.includes("resume")} onAct={act} />}
    </>
  );
}
