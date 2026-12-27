// The session's agents: totals, the main agent, a card per running or paused subagent and a line
// per finished one. Collapsed, it is a strip of one mark per subagent.

import { ChevronDown, ChevronRight } from "lucide-react";
import { useEffect, useState } from "react";

import type { SessionState } from "@imperium/client";
import { EmptyState } from "@imperium/ui";

import { modelName, useModelNames } from "../models/modelNames";
import type { Caller } from "../daemon/userCall";
import { useMachines } from "../pool/usePool";
import { isStopped, shownTaskStatus } from "../sessions/stop";
import { AgentPlaceholder, AgentRow, AgentStatus, type AgentActions } from "./AgentRows";
import { DASH, headerTotals, isLive, loadCollapsed, mainAgent, saveCollapsed } from "./agentSummary";

/** The current time, every second while `ticking`: running subagents' elapsed times count up. */
export function useNow(ticking: boolean): number {
  const [now, setNow] = useState(Date.now());
  useEffect(() => {
    if (!ticking) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, [ticking]);
  return now;
}

export function AgentsPanel({
  session,
  openAgent = null,
  onOpen,
  onResume,
  onCancel,
  onRetire,
  client = null,
}: {
  session: SessionState | null;
  /** Asks which computer each subagent runs on; without it no machine is shown. */
  client?: Caller | null;
  /** The subagent whose log the main panel shows, if any. */
  openAgent?: string | null;
} & AgentActions) {
  const tasks = session ? Object.values(session.tasks) : [];
  const now = useNow(tasks.some((task) => task.status === "running"));
  const machines = useMachines(client, session?.summary.session_id ?? null, tasks.map((task) => `${task.taskId}:${task.status}`).join(" "));
  const aliases = useModelNames();
  const [collapsed, setCollapsed] = useState(() => loadCollapsed());
  if (!session || tasks.length === 0) {
    return <EmptyState className="compact" title="No subagents" body="Subagents appear here when the agent delegates work." />;
  }
  const archived = session.summary.archived ?? false;
  // While the session is stopped its running subagents are halted: shown as paused.
  const stopped = isStopped(session);
  const sum = headerTotals(session, now);
  const main = mainAgent(session);
  const toggle = () => {
    saveCollapsed(!collapsed);
    setCollapsed(!collapsed);
  };
  // Running and paused first, each group in the order they were started.
  const ordered = [...tasks.filter(isLive), ...tasks.filter((task) => !isLive(task))];
  return (
    <div className="agents-crew">
      <div className="agents-totals">
        <button type="button" className="ghost" aria-expanded={!collapsed} aria-label={collapsed ? "Expand agents" : "Collapse agents"} onClick={toggle}>
          {collapsed ? <ChevronRight aria-hidden="true" /> : <ChevronDown aria-hidden="true" />}
        </button>
        <span>
          {sum.cost} · {sum.tokens} tokens · {sum.elapsed}
        </span>
        <span>
          {sum.running} running · {sum.done} done · {sum.failed} failed
          {sum.paused > 0 && ` · ${sum.paused} paused`}
        </span>
      </div>
      {collapsed ? (
        <ul className="agents-strip" aria-label="Subagents">
          {ordered.map((task) => {
            const label = `${task.title}, ${shownTaskStatus(task.status, stopped)}, ${task.profile ?? "no profile"}`;
            return (
              <li key={task.taskId}>
                <button type="button" className="ghost" aria-label={label} disabled={!onOpen} onClick={() => onOpen?.(task.taskId)}>
                  <AgentStatus status={shownTaskStatus(task.status, stopped)} />
                  <AgentPlaceholder profile={task.profile} />
                </button>
              </li>
            );
          })}
        </ul>
      ) : (
        <>
          <dl className="agents-main" aria-label="Main agent">
            <dt>Main agent</dt>
            <dd>
              {session.summary.model ? modelName(aliases, session.summary.model) : DASH} · effort {main.effort}
            </dd>
            <dd>
              {main.context} · {main.cost} · {main.time}
            </dd>
          </dl>
          <ul className="list agent-list" aria-label="Subagents">
            {ordered.map((task) => (
              <AgentRow
                key={task.taskId}
                task={task}
                now={now}
                stopped={stopped}
                open={task.taskId === openAgent}
                card={session.knowledge?.cards[task.taskId]}
                wait={session.waits?.[task.taskId]}
                machine={machines[task.taskId]}
                onOpen={onOpen}
                onResume={archived ? undefined : onResume}
                onCancel={archived ? undefined : onCancel}
                onRetire={archived ? undefined : onRetire}
              />
            ))}
          </ul>
        </>
      )}
    </div>
  );
}
