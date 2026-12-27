// One subagent in the Agents panel: a card while it runs or is paused, one line when it has ended.
// The row and the status mark are exported for the workflow tree to reuse.

import { BookOpen, CircleX, PanelTop, Play } from "lucide-react";

import {
  RESUME_TEXT,
  canKeep,
  describeWait,
  escapeHidden,
  formatCost,
  formatElapsed,
  rowNote,
  taskElapsed,
  type AgentWait,
  type TaskState,
} from "@imperium/client";
import type { KnowledgeCard } from "@imperium/protocol";
import { Badge } from "@imperium/ui";

import { Menu, type MenuItem } from "../components/Menu";
import { Tooltip } from "../components/Tooltip";
import { modelName, useModelNames } from "../models/modelNames";
import { shownTaskStatus } from "../sessions/stop";
import { DASH, isLive, progress, topTools } from "./agentSummary";

export type AgentActions = {
  /** Opens the subagent's log in the main panel. */
  onOpen?: (taskId: string) => void;
  /** Gives a finished or paused subagent a follow-up (`session.agent_resume`). */
  onResume?: (taskId: string, text: string) => Promise<unknown>;
  /** Ends a paused subagent (`session.agent_cancel`). */
  onCancel?: (taskId: string) => Promise<unknown>;
  /** Makes a knowledge agent an ordinary subagent again (`session.agent_knowledge`). */
  onRetire?: (taskId: string) => Promise<unknown>;
};

export function AgentStatus({ status }: { status: string }) {
  return <span className={`status-dot task-${status}`} role="img" aria-label={status} />;
}

/** Stands in for the profile's helmet bot until that art is approved. */
export function AgentPlaceholder({ profile }: { profile?: string }) {
  return (
    <span className="agent-bot" aria-hidden="true">
      {(profile ?? "agent").slice(0, 3)}
    </span>
  );
}

export function AgentRow({
  task,
  now,
  stopped,
  open,
  card,
  wait,
  machine,
  onOpen,
  onResume,
  onCancel,
  onRetire,
}: { task: TaskState; now: number; stopped: boolean; open: boolean; card?: KnowledgeCard; wait?: AgentWait; machine?: string } & AgentActions) {
  const aliases = useModelNames();
  const status = shownTaskStatus(task.status, stopped);
  const elapsed = taskElapsed(task, now);
  const paused = task.status === "paused";
  const live = isLive(task);
  const note = rowNote(card);
  const halted = stopped && task.status === "running";
  const model = modelName(aliases, task.model);
  const cost = formatCost(task.costUsd);
  // Why it is not moving, or why it failed.
  const reason = halted
    ? "Halted while the session is stopped"
    : paused
      ? "Paused for your message to the main agent"
      : task.status === "failed"
        ? task.report.split("\n")[0]
        : live
          ? (describeWait({ wait })?.text ?? "")
          : "";
  // Everything about the row, a line each: the tooltip's text.
  const details = [
    `${task.title} (${task.taskId})`,
    `${status} · ${model} · ${cost}`,
    machine ? `Runs on ${escapeHidden(machine)}` : "",
    reason,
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
      <AgentStatus status={status} />
      <AgentPlaceholder profile={task.profile} />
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
      <span className="agent-elapsed">{elapsed === null ? DASH : formatElapsed(elapsed)}</span>
      {live && (
        <span className="agent-card-body">
          <span>
            {task.profile ?? DASH} · {progress(task)}
          </span>
          <span>{topTools(task.toolCounts)}</span>
          <span>
            {model} · {cost} · {task.taskId}
          </span>
          {reason && <span className="agent-reason">{reason}</span>}
        </span>
      )}
    </>
  );
  return (
    <li>
      <div className={`row nav-row agent-row${live ? " agent-card" : ""}`}>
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
