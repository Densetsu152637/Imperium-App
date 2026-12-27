// The Agents panel of a workflow run: phases in program order, one row per agent, the run's caps
// Stop, and
// Resume for a stopped run. Starting and approving a run are not here.

import { useEffect, useState } from "react";

import type { DaemonClient } from "@imperium/client";
import type { SessionSummary, WorkflowEventParams, WorkflowRun } from "@imperium/protocol";
import { EmptyState } from "@imperium/ui";

import { turnCallerFor, wideningCaller } from "../daemon/userCall";
import { modelName, useModelNames } from "../models/modelNames";
import { AgentPlaceholder, AgentStatus } from "../panels/AgentRows";
import { agentState, applyWorkflowEvent, applyWorkflowEvents, budgetUsed, cut, dotStatus, isLiveRun, missedEvents, type WorkflowView } from "./workflowRun";

/** Follows the run of `sessionId`: fetched once per connection, then moved on by events. */
function useWorkflowRun(client: DaemonClient | null, sessionId: string, round: number): { view: WorkflowView | null; failed: boolean } {
  const [view, setView] = useState<WorkflowView | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!client) return;
    let live = true;
    let current: WorkflowView | null = null;
    let early: WorkflowEventParams[] = [];
    let fetching = false;
    setView(null);
    setFailed(false);
    const show = (next: WorkflowView) => {
      current = next;
      setView(next);
    };
    const fetch = () => {
      if (fetching) return;
      fetching = true;
      client
        .call<{ run: WorkflowRun }>("workflows.get", { session_id: sessionId })
        .then(({ run }) => {
          if (!live) return;
          show(applyWorkflowEvents({ run, logs: current?.logs ?? [] }, early));
          early = [];
        })
        // A daemon without workflows, or a run it does not hold.
        .catch(() => live && setFailed(true))
        .finally(() => {
          fetching = false;
        });
    };
    // Listening before asking, so that no event falls between the two.
    const off = client.onNotification((notification) => {
      if (notification.method !== "workflow.event") return;
      const event = notification.params as WorkflowEventParams;
      if (event.session_id !== sessionId) return;
      if (!current || fetching || missedEvents(current, event)) {
        early.push(event);
        fetch();
      } else {
        show(applyWorkflowEvent(current, event));
      }
    });
    fetch();
    return () => {
      live = false;
      off();
    };
  }, [client, sessionId, round]);
  return { view, failed };
}

export function WorkflowTree({
  client,
  sessionId,
  summary = null,
  openAgent = null,
  onOpen,
}: {
  client: DaemonClient | null;
  sessionId: string;
  /** The run's session, which says whether only the user may steer it. */
  summary?: Pick<SessionSummary, "reaches_further"> | null;
  /** The agent whose log the main panel shows, if any. */
  openAgent?: string | null;
  onOpen?: (agentId: string) => void;
}) {
  // Bumped by a resume, to read the run again.
  const [round, setRound] = useState(0);
  const { view, failed } = useWorkflowRun(client, sessionId, round);
  const aliases = useModelNames();
  const [stopError, setStopError] = useState<string | null>(null);
  const [resumeError, setResumeError] = useState<string | null>(null);
  if (!view) {
    return <EmptyState className="compact" title="Workflow" body={failed ? "This daemon cannot show the run." : "Loading the run…"} />;
  }
  const { run, logs } = view;
  const stop = () => {
    setStopError(null);
    if (!client) return;
    turnCallerFor(summary, wideningCaller(client), client)
      .call("workflows.stop", { session_id: sessionId })
      .catch(() => setStopError("Could not stop the run."));
  };
  // The daemon decides whether the run can resume, and asks the user where it must.
  const resume = () => {
    setResumeError(null);
    if (!client) return;
    turnCallerFor(summary, wideningCaller(client), client)
      .call("workflows.run", { workflow: run.workflow, resume: sessionId })
      .then(() => setRound((value) => value + 1))
      .catch((reason: unknown) => setResumeError(`Could not resume the run: ${reason instanceof Error ? reason.message : String(reason)}`));
  };
  return (
    <div className="agents-crew">
      <div className="agents-totals">
        <span>
          {cut(run.workflow)} · {run.status.replace("_", " ")}
        </span>
        <span>{budgetUsed(run)}</span>
        {isLiveRun(run) && (
          <button type="button" className="ghost" onClick={stop}>
            Stop
          </button>
        )}
        {run.status === "stopped" && (
          <button type="button" className="ghost" onClick={resume}>
            Resume
          </button>
        )}
      </div>
      {stopError && <p role="alert">{stopError}</p>}
      {resumeError && <p role="alert">{resumeError}</p>}
      {run.phases.map((phase, index) => (
        <section key={index} aria-label={`Phase ${cut(phase.name)}`}>
          <h3>{cut(phase.name)}</h3>
          <ul className="list agent-list">
            {phase.agents.map((agent) => (
              <li key={agent.agent_id}>
                <button type="button" className="ghost" aria-current={agent.agent_id === openAgent || undefined} disabled={!onOpen} onClick={() => onOpen?.(agent.agent_id)}>
                  <AgentStatus status={dotStatus(agent.status)} />
                  <AgentPlaceholder profile={agent.profile} />
                  <span>{cut(agent.label || agent.agent_id)}</span>
                  <small>
                    {[agentState(agent), agent.profile, agent.model && modelName(aliases, agent.model), `${agent.tokens.toLocaleString("en-US")} tokens`, agent.cost_usd === undefined ? undefined : `$${agent.cost_usd.toFixed(2)}`]
                      .filter(Boolean)
                      .join(" · ")}
                  </small>
                </button>
              </li>
            ))}
          </ul>
        </section>
      ))}
      {logs.length > 0 && (
        <ul className="list" aria-label="Run log">
          {logs.map((line, index) => (
            <li key={index}>{line}</li>
          ))}
        </ul>
      )}
    </div>
  );
}
