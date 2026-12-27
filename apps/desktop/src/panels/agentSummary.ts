// The numbers of the Agents panel, from the session's state. An unknown value is a dash, never zero.

import {
  ROOT,
  describeUse,
  formatCost,
  formatElapsed,
  formatTokens,
  totals,
  type SessionState,
  type TaskState,
} from "@imperium/client";

export const DASH = "—";

/** Header totals: every model call of the session, and the span of the subagents' work. */
export function headerTotals(session: SessionState, now: number) {
  const tasks = Object.values(session.tasks);
  const all = totals(session.calls);
  const started = tasks.flatMap((task) => (task.startedAt === null ? [] : [task.startedAt]));
  const ended = tasks.flatMap((task) => (task.status === "running" ? [now] : task.endedAt === null ? [] : [task.endedAt]));
  const count = (status: TaskState["status"]) => tasks.filter((task) => task.status === status).length;
  return {
    cost: formatCost(all.costUsd),
    tokens: session.calls.length ? formatTokens(all.prompt + all.completion) : DASH,
    elapsed: started.length && ended.length ? formatElapsed(Math.max(...ended) - Math.min(...started)) : DASH,
    running: count("running"),
    paused: count("paused"),
    done: count("finished"),
    failed: count("failed"),
  };
}

/** The main agent's row. Its time is the model time of the current or latest turn. */
export function mainAgent(session: SessionState) {
  const own = session.calls.filter((call) => call.agentId === ROOT);
  const turn = session.calls.slice(session.turnCallsFrom).filter((call) => call.agentId === ROOT);
  const breakdown = session.breakdowns[ROOT];
  return {
    effort: session.summary.effort ?? DASH,
    context: breakdown ? describeUse(breakdown) : DASH,
    cost: formatCost(totals(own).costUsd),
    time: turn.length ? formatElapsed(turn.reduce((sum, call) => sum + call.durationMs, 0)) : DASH,
  };
}

/** A card's progress: plan steps done of all, else how full the context is. */
export function progress(task: Pick<TaskState, "plan" | "contextFill">): string {
  const steps = task.plan?.steps ?? [];
  if (steps.length) return `${steps.filter((step) => step.status === "done").length}/${steps.length} steps`;
  const fill = task.contextFill;
  if (fill && fill.contextWindow > 0) return `context ${Math.round((fill.promptTokens / fill.contextWindow) * 100)}%`;
  return DASH;
}

/** The three tools used most, most used first. */
export function topTools(counts: Record<string, number> | undefined): string {
  const top = Object.entries(counts ?? {})
    .sort(([a, x], [b, y]) => y - x || a.localeCompare(b))
    .slice(0, 3);
  return top.length ? top.map(([tool, n]) => `${tool} ×${n}`).join(", ") : DASH;
}

/** Finished and failed subagents take one line; running and paused ones a card. */
export const isLive = (task: Pick<TaskState, "status">): boolean => task.status === "running" || task.status === "paused";

const COLLAPSED_KEY = "imperium.agentsPanel.collapsed";

export function loadCollapsed(storage: Pick<Storage, "getItem"> | undefined = globalThis.localStorage): boolean {
  try {
    return storage?.getItem(COLLAPSED_KEY) === "1";
  } catch {
    return false;
  }
}

export function saveCollapsed(collapsed: boolean, storage: Pick<Storage, "setItem"> | undefined = globalThis.localStorage): void {
  try {
    storage?.setItem(COLLAPSED_KEY, collapsed ? "1" : "0");
  } catch {
    // Storage may be unavailable: the panel then opens expanded next time.
  }
}
