// Delegated tasks as a compact list: one row per subagent with its status, title, and how long
// it has run. Its model, cost and task id are a second line where the panel is wide enough, and
// a tooltip on hover and keyboard focus at every width (never a native title). Choosing one opens
// its log in the main session panel (AgentView), where it can be messaged and steered. A subagent
// paused by a steering message to the root offers Resume and Cancel in its menu too.

import { BookOpen, CircleX, PanelTop, Play } from "lucide-react";
import { useEffect, useState } from "react";

import {
  RESUME_TEXT,
  escapeHidden,
  formatElapsed,
  taskElapsed,
  canKeep,
  rowNote,
  formatCost,
  type SessionState,
  type TaskState,
} from "@imperium/client";
import { Badge, EmptyState } from "@imperium/ui";
import { Menu, type MenuItem } from "../components/Menu";
import { Tooltip } from "../components/Tooltip";
import { modelName, useModelNames } from "../models/modelNames";
import type { Caller } from "../daemon/userCall";
import { useMachines } from "../pool/usePool";
import type { KnowledgeCard } from "@imperium/protocol";

import { isStopped, shownTaskStatus } from "../sessions/stop";


type Actions = {
  /** Opens the subagent's log in the main panel. */
  onOpen?: (taskId: string) => void;
  /** Gives a finished or paused subagent a follow-up (`session.agent_resume`). */
  onResume?: (taskId: string, text: string) => Promise<unknown>;
  /** Ends a paused subagent (`session.agent_cancel`). */
  onCancel?: (taskId: string) => Promise<unknown>;
  /** Makes a knowledge agent an ordinary subagent again (`session.agent_knowledge`). */
  onRetire?: (taskId: string) => Promise<unknown>;
};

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
} & Actions) {
  const tasks = session ? Object.values(session.tasks) : [];
  const now = useNow(tasks.some((task) => task.status === "running"));
  const machines = useMachines(client, session?.summary.session_id ?? null, tasks.map((task) => `${task.taskId}:${task.status}`).join(" "));
  if (tasks.length === 0) {
    return <EmptyState className="compact" title="No subagents" body="Subagents appear here when the agent delegates work." />;
  }
  const archived = session?.summary.archived ?? false;
  // While the session is stopped its running subagents are halted: shown as paused.
  const stopped = session ? isStopped(session) : false;
  return (
    <ul className="list agent-list" aria-label="Subagents">
      {tasks.map((task) => (
        <AgentRow
          key={task.taskId}
          task={task}
          now={now}
          stopped={stopped}
          open={task.taskId === openAgent}
          card={session?.knowledge?.cards[task.taskId]}
          machine={machines[task.taskId]}
          onOpen={onOpen}
          onResume={archived ? undefined : onResume}
          onCancel={archived ? undefined : onCancel}
          onRetire={archived ? undefined : onRetire}
        />
      ))}
    </ul>
  );
}

function AgentRow({
  task,
  now,
  stopped,
  open,
  onOpen,
  onResume,
  onCancel,
  onRetire,
  card,
  machine,
}: { task: TaskState; now: number; stopped: boolean; open: boolean; card?: KnowledgeCard; machine?: string } & Actions) {
  const aliases = useModelNames();
  const status = shownTaskStatus(task.status, stopped);
  const elapsed = taskElapsed(task, now);
  const paused = task.status === "paused";
  const note = rowNote(card);
  const halted = stopped && task.status === "running";
  const model = modelName(aliases, task.model);
  const cost = formatCost(task.costUsd);
  // Everything about the row, a line each: the tooltip's text.
  const details = [
    `${task.title} (${task.taskId})`,
    `${status} · ${model} · ${cost}`,
    machine ? `Runs on ${escapeHidden(machine)}` : "",
    halted ? "Halted while the session is stopped" : "",
    note ? `Knowledge agent: ${note.title}` : "",
  ].filter(Boolean);
  const items: MenuItem[] = onOpen ? [{ label: "Open log", icon: PanelTop, onSelect: () => onOpen(task.taskId) }] : [];
  if (paused && onResume) {
    items.push({ label: "Resume", icon: Play, onSelect: () => void onResume(task.taskId, RESUME_TEXT).catch(() => {}) });
  }
  if (paused && onCancel) {
    items.push({ label: "Cancel", icon: CircleX, danger: true, onSelect: () => void onCancel(task.taskId).catch(() => {}) });
  }
  if (canKeep(task.status, card) && onOpen) {
    items.push({ label: "Keep as knowledge…", icon: BookOpen, onSelect: () => onOpen(task.taskId) });
  }
  if (card && onRetire) {
    items.push({ label: "Retire knowledge agent", icon: CircleX, onSelect: () => void onRetire(task.taskId).catch(() => {}) });
  }
  const line = (
    <>
      <span className={`status-dot task-${status}`} role="img" aria-label={status} />
      <span className="name">{task.title}</span>
      {note && (
        // What it knows about is in the row's tooltip, so the badge needs none of its own.
        <Badge tone="accent" className="knowledge" focusable={false}>
          {note.badge}
        </Badge>
      )}
      {machine && (
        <Badge tone="accent" focusable={false}>
          {escapeHidden(machine)}
        </Badge>
      )}
      {elapsed !== null && <span className="agent-elapsed">{formatElapsed(elapsed)}</span>}
      <span className="agent-row-sub">
        {model} · {cost} · {task.taskId}
        {halted && " · halted while the session is stopped"}
      </span>
    </>
  );
  return (
    <li>
      <div className="row nav-row agent-row">
        {onOpen ? (
          <Tooltip
            text={details.map((detail, index) => (
              <span key={index} className="agent-row-detail">
                {detail}
              </span>
            ))}
          >
            <button
              type="button"
              className={`row-main agent-row-main${open ? " selected" : ""}`}
              aria-current={open ? "true" : undefined}
              onClick={() => onOpen(task.taskId)}
            >
              {line}
            </button>
          </Tooltip>
        ) : (
          // Nothing to open it in (no session panel): the row is text, not a dead button.
          <div className="row-main agent-row-main">{line}</div>
        )}
        {items.length > 0 && <Menu label={`More for ${task.title}`} items={items} />}
      </div>
    </li>
  );
}
