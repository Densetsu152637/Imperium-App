// Session state built from the daemon's event stream: the root agent's transcript, each
// subagent's task, the current plan, and the per-call telemetry the panels display.

import type {
  BrowserSiteAsk,
  AgentEvent,
  Attachment,
  EnvironmentInfo,
  ContextCategory,
  PauseCause,
  PermissionDecision,
  PermissionOption,
  PermissionRule,
  Plan,
  QueuedMessage,
  Question,
  ResumePolicy,
  SessionEvent,
  SessionStatus,
  SessionSummary,
  TokenCountMethod,
  TokenUsage,
} from "@imperium/protocol";
import type { AgentSnapshot, SessionSnapshot } from "@imperium/mod-sdk";

import { taskTitle } from "./agentView.ts";
import { applyLabelled, describeHarnessApproval, type Labelled } from "./harness.ts";
import { applyKnowledge, emptyKnowledge, type KnowledgeState } from "./knowledge.ts";
import { applyBrowserView, applyPreviewEvent, type BrowserDriver, type BrowserMirror } from "./preview.ts";
import { closeThinking, foldThinking, type ThinkingEntry } from "./thinking.ts";
import { PROGRAM_TOOL } from "./toolCalls.ts";
import { applySent, applyWait, type Sent, type Waits } from "./waits.ts";

export { taskTitle };

export const ROOT = "root";

/** How a denied tool call's output begins (imperium-engine `agent/rejections.rs` DENIED). */
const DENIED_OUTPUT = "The user denied this action.";

/** What became of a permission request: the user's decision, or withdrawn by the agent. */
export type PermissionOutcome = PermissionDecision | "withdrawn";

/** A transcript entry; `event` is the index of the history event that started it, which
 * session search hits point at (see sessionSearch.ts). */
export type Entry = EntryBody & { event?: number };

type EntryBody =
  | { kind: "user"; text: string; attachments?: Attachment[] }
  /** A steering message that joined the running turn; `paused` lists the subagents it paused. */
  | { kind: "steer"; text: string; paused: string[]; attachments?: Attachment[] }
  | { kind: "assistant"; text: string; interrupted?: boolean }
  /** The model's reasoning, shown collapsed (see thinking.ts). */
  | ThinkingEntry
  | ToolEntry
  | {
      kind: "permission";
      agentId: string;
      requestId: number;
      tool: string;
      summary: string;
      /** The rule "Always allow" adds, when the daemon suggests one. */
      suggestedRule?: PermissionRule;
      /** The paired computer whose task asks; absent for this one. */
      worker?: string;
      /** The answers the daemon offers, in order; absent from one that predates them. */
      options?: PermissionOption[];
      /** The rules `allow_always` saves. */
      suggestedRules?: PermissionRule[];
      /** Closed by `permission_resolved` before the tool events said how. */
      resolved?: boolean;
      /** Set when the request is about a website: the daemon's site answers it offers. */
      site?: BrowserSiteAsk;
      answered: boolean;
      /**
       * How it was answered, when known: the user's decision in this window, `allow` once its
       * tool started, or `withdrawn` (with `withdrawnReason`) when the agent took it back.
       */
      decision?: PermissionOutcome;
      withdrawnReason?: string;
    }
  /** `closedReason` is set when the turn that asked failed before they were answered. */
  | { kind: "questions"; requestId: number; questions: Question[]; answered: boolean; closedReason?: string }
  /** A plan waiting for the user's review; only the root agent submits one. */
  | { kind: "plan_review"; requestId: number; plan: string; answered: boolean }
  | { kind: "task"; taskId: string; title: string; brief: string; model: string }
  | { kind: "turn"; usage: TokenUsage; costUsd: number | null; steps: number }
  | { kind: "error"; message: string }
  /** `stopped`: it ends a turn the user stopped (a `turn_failed` that is not a failure). */
  | { kind: "notice"; message: string; stopped?: true }
  /** A harness version a model wrote; `source` is untrusted and shown as plain text. */
  | { kind: "harness"; name: string; version: number; description: string; source: string; diagnostics: string[] }
  | SuggestionEntry;

/** One tool call, shown as a collapsed row that opens to its arguments and result. */
export type ToolEntry = {
  kind: "tool";
  callId: string;
  /** The tool's name; empty in history recorded before it was sent. */
  tool: string;
  summary: string;
  /** The JSON arguments as the model wrote them; empty when not sent. */
  arguments: string;
  /** `null` while it runs. */
  ok: boolean | null;
  output: string;
  /** Run time; `null` while it runs or when it never started (denied, invalid, blocked). */
  durationMs: number | null;
  /** For a call a `run_script` program made: the id of that program's own call (see toolCalls.ts). */
  parentCallId?: string;
};

/** A model download suggestion and what became of it (see docs/07-desktop-ui.md). */
export type SuggestionEntry = {
  kind: "suggestion";
  id: string;
  need: string;
  repo: string;
  quant: string;
  /** What to switch to once it is downloaded. */
  model: string;
  sizeBytes: number;
  fit: string;
  reason: string;
  /** `pending` until answered; then as `model_suggestion_update` reports. */
  state: "pending" | "downloading" | "ready" | "failed" | "cancelled" | "dismissed" | "disabled";
  jobId: string | null;
  message: string | null;
};

export type TaskState = {
  taskId: string;
  /** A short name for lists and headers (see taskTitle); the id is secondary. */
  title: string;
  brief: string;
  model: string;
  /** `paused`: stopped at a safe point for a steering message to the root; resume or cancel it. */
  status: "running" | "paused" | "finished" | "failed";
  /** Its transcript, as the root's: turns, steering, replies, and tool calls. */
  entries: Entry[];
  report: string;
  costUsd: number | null;
  /** Messages waiting for it while it runs (`session.send` with its `agent_id`). */
  queue: QueuedMessage[];
  plan: Plan | null;
  /** When its current run started and ended (Unix ms), from the daemon; null in older journals. */
  startedAt: number | null;
  endedAt: number | null;
  /** Index in the session's `calls` where this task's current run (spawn or resume) began. */
  callsFrom: number;
  /** The named agent or spawn role; absent for a plain subagent. */
  profile?: string;
  /** The effort level the spawn asked for. */
  effort?: string;
  /** The agent that spawned it. */
  parent?: string;
  /** Tokens of its model calls, across resumes. */
  tokens?: number;
  /** How full its latest request's context was. */
  contextFill?: { promptTokens: number; contextWindow: number } | null;
  /** How often it used each tool, and the calls counted. */
  toolCounts?: Record<string, number>;
  countedCalls?: string[];
};

/** A subagent's name by id, for lines that mention it; the id when it is not known. */
export const agentName = (session: Pick<SessionState, "tasks">, agentId: string): string =>
  session.tasks[agentId]?.title ?? agentId;

export type ModelCall = {
  at: number;
  agentId: string;
  model: string;
  usage: TokenUsage;
  durationMs: number;
  ttftMs: number | null;
  tokensPerSec: number | null;
  costUsd: number | null;
};

/** What one agent's latest model call read, by category (see docs/03-agent-engine.md). */
export type ContextBreakdown = {
  at: number;
  agentId: string;
  model: string;
  /** Tokens the model reads per request; null when unknown. */
  contextWindow: number | null;
  method: TokenCountMethod;
  /** In a fixed order; `overhead` (chat template and formatting) is last and may be negative. */
  categories: ContextCategory[];
  /** The provider's reported prompt size; the categories add up to it. */
  promptTokens: number | null;
  cachedTokens: number;
  /** The model table's `context_window`: the configured maximum; null when the row sets none. */
  configuredWindow: number | null;
  /** Tokens held back for the reply (the call's `max_tokens`); null when it set no cap. */
  reservedOutput: number | null;
  /** Tokens of context a local server holds for the agent; null for hosted models. */
  allocatedContext: number | null;
};

export type SessionState = {
  summary: SessionSummary;
  /** The root agent's transcript, plus permission requests from any agent. */
  entries: Entry[];
  tasks: Record<string, TaskState>;
  plan: Plan | null;
  calls: ModelCall[];
  /** Index in `calls` where the root agent's current (or latest) turn began. */
  turnCallsFrom: number;
  /** Each agent's latest context breakdown, by agent id. */
  breakdowns: Record<string, ContextBreakdown>;
  busy: boolean;
  /** The root conversation holds secret data (`conversation_labelled`). */
  labelled?: Labelled | null;
  /** Messages waiting for the root agent, in delivery order (steering ones join its turn). */
  queue: QueuedMessage[];
  /** The agent's browser after its latest action. */
  browser: { url: string; title: string; screenshot: string } | null;
  /** The browser's open tabs and the latest page of each (the Browser panel's tab strip). */
  browserTabs: BrowserMirror | null;
  /** Who drives that browser: the agent, or the user who took it over (preview.ts). */
  driver: BrowserDriver;
  /** The page the Preview panel shows, as an agent opened it. */
  preview: { url: string; command: string | null } | null;
  status: SessionStatus;
  /** What a watching or merged session follows, such as `owner/repo#12`. */
  statusDetail: string | null;
  /** While paused: when the session tries again after a usage limit (0 when it waits for a quiet machine), and why. */
  pause: { untilMs: number; reason: string; cause: PauseCause } | null;
  /** Finished plans that wait for the user's review. */
  planReviews?: { requestId: number; plan: string }[];
  /** When this window last saw the session change, for ordering lists. */
  updatedAt: number;
  /** Events applied so far: the index the next one has in the session's history. */
  eventCount: number;
  /** Agents that have not produced output yet, and what they wait on (waits.ts). */
  waits: Waits;
  /** A message this window sent that has not started a turn yet. */
  sent: Sent | null;
  /** Knowledge agents' cards and the questions asked of them (knowledge.ts). */
  knowledge: KnowledgeState;
};

/** The daemon's default, for sessions this window creates before their summary arrives. */
export const DEFAULT_RESUME_POLICY: ResumePolicy = {
  mode: "wait_for_reset",
  at_time: null,
  retry_every_minutes: 5,
  max_wait_hours: 12,
};

export const newSession = (summary: SessionSummary, updatedAt = 0): SessionState => ({
  summary,
  entries: [],
  tasks: {},
  plan: null,
  calls: [],
  turnCallsFrom: 0,
  breakdowns: {},
  busy: false,
  queue: [],
  browser: null,
  browserTabs: null,
  driver: "agent",
  preview: null,
  status: summary.status,
  statusDetail: summary.status_detail,
  pause: summary.hold ? { untilMs: 0, reason: summary.hold.reason, cause: summary.hold.cause } : null,
  updatedAt,
  eventCount: 0,
  waits: {},
  sent: null,
  knowledge: emptyKnowledge,
});

/** What the app supplies where the session logic needs something only it knows: a model as notices name it
 * (its alias when it has one). Without it, a model is named by its id. */
export type SessionOptions = { modelName?: (model: string) => string };

/** Looks an environment up by id; the app supplies it (the daemon lists the environments, not the sessions). */
export type EnvironmentLookup = (environments: readonly EnvironmentInfo[], id: string | null | undefined) => EnvironmentInfo | null;

/** A pause time as `HH:MM`, with the weekday when it is not today. */
export function formatResumeTime(unixMs: number): string {
  const at = new Date(unixMs);
  const time = at.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  return at.toDateString() === new Date().toDateString()
    ? time
    : `${at.toLocaleDateString([], { weekday: "short" })} ${time}`;
}

/** The session's name for lists and headers: its title, else its first message. */
export function sessionTitle(session: SessionState): string {
  const title = session.summary.title.trim();
  if (title) return title;
  const first = session.entries.find((entry) => entry.kind === "user")?.text.trim();
  return first ? first.split("\n")[0].slice(0, 80) : "New session";
}

/** The `run_script` call that a finish with no start belongs to, from its id (`<program>:<n>`):
 * an inner call refused before it started names no parent in its event. */
function programOf(entries: readonly { kind: string }[], callId: string): string | undefined {
  const at = callId.lastIndexOf(":");
  if (at <= 0) return undefined;
  const parent = callId.slice(0, at);
  const isProgram = (entry: { kind: string }) =>
    entry.kind === "tool" && (entry as ToolEntry).callId === parent && (entry as ToolEntry).tool === PROGRAM_TOOL;
  return entries.some(isProgram) ? parent : undefined;
}

/** A subagent's running totals after `event`; a tool call is counted once. */
function measure(task: TaskState, event: SessionEvent): TaskState {
  if (event.type === "model_call_completed") {
    return { ...task, tokens: (task.tokens ?? 0) + event.usage.prompt_tokens + event.usage.completion_tokens };
  }
  if (event.type === "context_breakdown") {
    const { prompt_tokens: promptTokens, context_window: contextWindow } = event;
    const contextFill = promptTokens == null || contextWindow == null ? null : { promptTokens, contextWindow };
    return { ...task, contextFill };
  }
  if (event.type === "tool_started" && !task.countedCalls?.includes(event.call_id)) {
    const toolCounts = { ...task.toolCounts, [event.tool]: (task.toolCounts?.[event.tool] ?? 0) + 1 };
    return { ...task, toolCounts, countedCalls: [...(task.countedCalls ?? []), event.call_id] };
  }
  return task;
}

/** Applies one event to a transcript; returns a new array (inputs are never mutated). `tasks`
 * names subagents in the lines that mention them. */
function applyToEntries(
  incoming: Entry[],
  { event }: AgentEvent,
  tasks: Record<string, TaskState> = {},
  options: SessionOptions = {},
): Entry[] {
  const shown = options.modelName ?? ((model: string) => model);
  // A thinking block still open when its turn ends, fails or pauses, when it is steered, or when the
  // next one starts, never got its `thinking_finished` (the daemon died or the request was interrupted):
  // it is closed with what its own timestamps say.
  const entries = ["turn_started", "turn_completed", "turn_failed", "paused", "steered"].includes(event.type) ? closeThinking(incoming) : incoming;
  const next = [...entries];
  const last = next.at(-1);
  switch (event.type) {
    case "turn_started":
      next.push({ kind: "user", text: event.text, ...(event.attachments?.length ? { attachments: event.attachments } : {}) });
      break;
    case "steered":
      if (event.interrupted_model && last?.kind === "assistant") {
        next[next.length - 1] = { ...last, interrupted: true };
      }
      next.push({
        kind: "steer",
        text: event.text,
        paused: event.paused ?? [],
        ...(event.attachments?.length ? { attachments: event.attachments } : {}),
      });
      break;
    case "text_delta":
      if (last?.kind === "assistant") next[next.length - 1] = { ...last, text: last.text + event.text };
      else next.push({ kind: "assistant", text: event.text });
      break;
    case "thinking_delta":
    case "thinking_finished":
      return foldThinking(entries, event);
    case "tool_started":
      next.push({
        kind: "tool",
        callId: event.call_id,
        tool: event.tool,
        summary: event.summary,
        arguments: event.arguments ?? "",
        ok: null,
        output: "",
        durationMs: null,
        ...(event.parent_call_id ? { parentCallId: event.parent_call_id } : {}),
      });
      break;
    case "tool_finished": {
      const index = next.findLastIndex((entry) => entry.kind === "tool" && entry.callId === event.call_id && entry.ok === null);
      if (index >= 0) {
        const tool = next[index] as ToolEntry;
        next[index] = { ...tool, ok: event.ok, output: event.output, durationMs: event.duration_ms ?? null };
      } else {
        // Denied, invalid, and blocked calls finish without a start event: the first line of
        // the reason is the row, and a longer reason opens below it.
        const [first, ...rest] = event.output.split("\n");
        const parentCallId = programOf(next, event.call_id);
        next.push({
          ...(parentCallId ? { parentCallId } : {}),
          kind: "tool",
          callId: event.call_id,
          tool: event.tool ?? "",
          summary: first,
          arguments: "",
          ok: event.ok,
          output: rest.length > 0 ? event.output : "",
          durationMs: null,
        });
      }
      break;
    }
    case "task_spawned":
      next.push({
        kind: "task",
        taskId: event.task_id,
        title: taskTitle(event.title, event.brief),
        brief: event.brief,
        model: event.model,
      });
      break;
    case "turn_completed":
      next.push({ kind: "turn", usage: event.usage, costUsd: event.cost_usd, steps: event.steps });
      break;
    case "turn_failed":
      next.push(
        event.stopped === "user" ? { kind: "notice", message: event.message, stopped: true } : { kind: "error", message: event.message },
      );
      break;
    case "notice":
      next.push({ kind: "notice", message: event.message });
      break;
    case "media_created":
      next.push({ kind: "notice", message: `Created ${event.kind} ${event.path}` });
      break;
    case "harness_authored":
      next.push({
        kind: "harness",
        name: event.name,
        version: event.version,
        description: event.description,
        source: event.source,
        diagnostics: event.diagnostics,
      });
      break;
    case "harness_approved":
      next.push({ kind: "notice", message: describeHarnessApproval(event) });
      break;
    case "memory_used":
      next.push({ kind: "notice", message: `Recalled ${event.names.join(", ")}` });
      break;
    case "memory_saved":
      next.push({ kind: "notice", message: `Saved memory ${event.name} (${event.scope})` });
      break;
    case "context_manifest": {
      const required = event.items.filter((item) => item.required).length;
      next.push({
        kind: "notice",
        message: `Context for ${event.role}: ${required} required, ${event.documentation.length} documentation pointers`,
      });
      break;
    }
    case "context_loaded":
      next.push({ kind: "notice", message: `Loaded ${event.references.join(", ")}` });
      break;
    case "extension_loaded":
      next.push({
        kind: "notice",
        message:
          event.kind === "skill"
            ? `Loaded skill ${event.name}`
            : `Activated plugin ${event.name} (${event.tools?.length ?? 0} tools)`,
      });
      break;
    case "tools_loaded":
      next.push({
        kind: "notice",
        message: `${event.via === "search" ? "Looked up tools" : "Ran through call_tool"}: ${event.names.join(", ")}`,
      });
      break;
    case "paused":
      next.push({
        kind: "notice",
        message:
          event.cause !== "usage_limit"
            ? `Background work paused: ${event.reason}. Resume now to skip the wait.`
            : event.until_unix_ms > 0
              ? `Usage limit reached; waiting until ${formatResumeTime(event.until_unix_ms)}`
              : "Usage limit reached; waiting",
      });
      break;
    case "resumed":
      next.push({ kind: "notice", message: "Resumed" });
      break;
    case "context_compacted":
      next.push({
        kind: "notice",
        message:
          `Context compacted to fit ${shown(event.model)}: ${formatTokens(event.before_tokens)} → ` +
          `${formatTokens(event.after_tokens)} tokens; ${event.summarised_messages} earlier messages ` +
          `summarised by ${shown(event.summary_model)}`,
      });
      break;
    case "model_suggestion":
      next.push({
        kind: "suggestion",
        id: event.id,
        need: event.need,
        repo: event.repo,
        quant: event.quant,
        model: event.model,
        sizeBytes: event.size_bytes,
        fit: event.fit,
        reason: event.reason,
        state: "pending",
        jobId: null,
        message: null,
      });
      break;
    case "model_suggestion_update": {
      const index = next.findLastIndex((entry) => entry.kind === "suggestion" && entry.id === event.id);
      if (index >= 0) {
        const suggestion = next[index] as SuggestionEntry;
        next[index] = {
          ...suggestion,
          state: event.state,
          jobId: event.job_id ?? suggestion.jobId,
          model: event.model ?? suggestion.model,
          message: event.message,
        };
      }
      break;
    }
    case "task_resumed":
      next.push({
        kind: "notice",
        message: `Continued ${tasks[event.task_id]?.title ?? event.task_id} on ${shown(event.model)}: ${event.text.split("\n")[0]}`,
      });
      break;
    // A takeover and a skip already come with the engine's own notice. The question is a
    // model's words: a notice shows it as plain text.
    case "escalation_question":
      next.push({ kind: "notice", message: `Consul asks about ${tasks[event.task_id]?.title ?? event.task_id}: ${event.question}` });
      break;
    case "escalation_handback":
      next.push({ kind: "notice", message: `Consul handed ${tasks[event.task_id]?.title ?? event.task_id} back: ${event.status}` });
      break;
    case "model_changed":
      next.push({
        kind: "notice",
        message: event.from ? `Switched model from ${shown(event.from)} to ${shown(event.to)}` : `Model set to ${shown(event.to)}`,
      });
      break;
    default:
      break;
  }
  return next;
}

/** Closes the unanswered cards of `agentId`: the root agent's since its turn began (a lesson proposed
 * after an earlier turn still waits) with its questions, which only it asks; all of a subagent's. */
function closeOpen(entries: Entry[], agentId: string, reason: string): Entry[] {
  const from = agentId === ROOT ? entries.findLastIndex((entry) => entry.kind === "user") : 0;
  return entries.map((entry, index) => {
    if (index < from) return entry;
    if (entry.kind === "permission" && entry.agentId === agentId && !entry.answered)
      return { ...entry, answered: true, decision: "withdrawn" as const, withdrawnReason: reason };
    if (entry.kind === "questions" && agentId === ROOT && !entry.answered) return { ...entry, answered: true, closedReason: reason };
    return entry;
  });
}

/** Applies one event; returns a new state (inputs are never mutated). `now` stamps waits that begin;
 * `options` carries what the app supplies. */
export function applyEvent(
  state: SessionState,
  agentEvent: AgentEvent,
  now: number = Date.now(),
  options: SessionOptions = {},
): SessionState {
  const { agent_id: agentId, event } = agentEvent;
  let entries = state.entries;

  // A request is answered once its agent moves on to running or finishing a tool. A tool that
  // starts was allowed (not whether once or for the session); one that finishes, unstarted, with
  // the engine's denial (imperium-engine `agent/rejections.rs` DENIED) was denied. Both come back
  // from the session's history, so the decision still reads right after a reload.
  if (event.type === "tool_started" || event.type === "tool_finished") {
    const inferred: PermissionOutcome | undefined =
      event.type === "tool_started" ? "allow" : !event.ok && event.output.startsWith(DENIED_OUTPUT) ? "deny" : undefined;
    entries = entries.map((entry) =>
      entry.kind === "permission" && entry.agentId === agentId && (!entry.answered || (entry.resolved && !entry.decision))
        ? { ...entry, answered: true, ...(inferred && !entry.decision ? { decision: inferred } : {}) }
        : entry,
    );
  }
  // Answered or expired, from any client. The decision still comes from the tool events.
  if (event.type === "permission_resolved") {
    entries = entries.map((entry) =>
      entry.kind === "permission" && entry.requestId === event.request_id && !entry.answered ? { ...entry, answered: true, resolved: true } : entry,
    );
  }
  if (event.type === "permission_withdrawn") {
    entries = entries.map((entry) =>
      entry.kind === "permission" && entry.requestId === event.request_id && !entry.answered
        ? { ...entry, answered: true, decision: "withdrawn" as const, withdrawnReason: event.reason }
        : entry,
    );
  }
  // An agent whose turn failed or whose task ended waits for nothing. The daemon ends both this way
  // for a session it rebuilds after a restart.
  if (event.type === "turn_failed") entries = closeOpen(entries, agentId, event.message);
  if (event.type === "task_finished") entries = closeOpen(entries, agentId, "the task ended");
  if (event.type === "permission_requested") {
    entries = [
      ...entries,
      {
        kind: "permission",
        agentId,
        requestId: event.request_id,
        tool: event.tool,
        summary: event.summary,
        suggestedRule: event.suggested_rule,
        options: event.options,
        suggestedRules: event.suggested_rules,
        site: event.site,
        ...(event.worker ? { worker: event.worker } : {}),
        answered: false,
      },
    ];
  }

  let planReviews = state.planReviews;
  if (event.type === "plan_review_requested") {
    const review = { requestId: event.request_id, plan: event.plan };
    planReviews = [...(planReviews ?? []).filter((r) => r.requestId !== review.requestId), review];
  }
  if (event.type === "plan_review_resolved") {
    planReviews = planReviews?.filter((r) => r.requestId !== event.request_id);
  }
  if (event.type === "turn_failed" && agentId === ROOT) planReviews = undefined;

  if (event.type === "questions_asked") {
    entries = [...entries, { kind: "questions", requestId: event.request_id, questions: event.questions, answered: false }];
  }
  if (event.type === "plan_review_requested") {
    entries = [...entries, { kind: "plan_review", requestId: event.request_id, plan: event.plan, answered: false }];
  }
  if (event.type === "plan_review_resolved") {
    const requestId = event.request_id;
    entries = entries.map((entry) =>
      entry.kind === "plan_review" && entry.requestId === requestId ? { ...entry, answered: true } : entry,
    );
  }
  if (event.type === "questions_answered") {
    const requestId = event.request_id;
    entries = entries.map((entry) =>
      entry.kind === "questions" && entry.requestId === requestId ? { ...entry, answered: true } : entry,
    );
  }

  let { summary, tasks, plan, calls, turnCallsFrom, breakdowns, busy, queue, browser, browserTabs, status, statusDetail, pause } = state;
  if (event.type === "model_changed" && agentId === ROOT) summary = { ...summary, model: event.to };
  if (event.type === "status_changed") {
    status = event.status;
    statusDetail = event.detail;
  }
  if (event.type === "paused") pause = { untilMs: event.until_unix_ms, reason: event.reason, cause: event.cause };
  if (event.type === "resumed") pause = null;
  if (event.type === "browser_view") {
    browser = { url: event.url, title: event.title, screenshot: event.screenshot };
    browserTabs = applyBrowserView(browserTabs, event);
  }
  const { driver, preview } = applyPreviewEvent({ driver: state.driver ?? "agent", preview: state.preview ?? null }, event);
  if (event.type === "model_call_completed") {
    calls = [
      ...calls,
      {
        at: Date.now(),
        agentId,
        model: event.model,
        usage: event.usage,
        durationMs: event.duration_ms,
        ttftMs: event.time_to_first_token_ms,
        tokensPerSec: event.tokens_per_sec,
        costUsd: event.cost_usd,
      },
    ];
  }
  if (event.type === "context_breakdown") {
    breakdowns = {
      ...breakdowns,
      [agentId]: {
        at: Date.now(),
        agentId,
        model: event.model,
        contextWindow: event.context_window,
        method: event.method,
        categories: event.categories,
        promptTokens: event.prompt_tokens,
        cachedTokens: event.cached_tokens,
        // Absent from a daemon before protocol 0.69 and from older journals.
        configuredWindow: event.configured_window ?? null,
        reservedOutput: event.reserved_output_tokens ?? null,
        allocatedContext: event.allocated_context ?? null,
      },
    };
  }

  const measured = agentId === ROOT ? undefined : tasks[agentId];
  if (measured) tasks = { ...tasks, [agentId]: measure(measured, event) };

  if (agentId === ROOT) {
    entries = applyToEntries(entries, agentEvent, tasks, options);
    if (event.type === "plan_updated") plan = event.plan;
    if (event.type === "queue_changed") queue = event.messages;
    if (event.type === "turn_started") {
      busy = true;
      turnCallsFrom = calls.length;
    }
    if (event.type === "turn_completed" || event.type === "turn_failed") busy = false;
    if (event.type === "task_spawned") {
      tasks = {
        ...tasks,
        [event.task_id]: {
          taskId: event.task_id,
          title: taskTitle(event.title, event.brief),
          brief: event.brief,
          model: event.model,
          status: "running",
          entries: [],
          report: "",
          costUsd: null,
          queue: [],
          plan: null,
          startedAt: event.at_ms ?? null,
          endedAt: null,
          callsFrom: calls.length,
          profile: event.profile,
          effort: event.effort,
          parent: event.parent_id ?? agentId,
          tokens: 0,
          contextFill: null,
          toolCounts: {},
          countedCalls: [],
        },
      };
    }
    // A finished subagent given a follow-up works again with its earlier conversation.
    if (event.type === "task_resumed" && tasks[event.task_id]) {
      const task = tasks[event.task_id];
      tasks = {
        ...tasks,
        [event.task_id]: {
          ...task,
          status: "running",
          model: event.model,
          report: "",
          startedAt: event.at_ms ?? null,
          endedAt: null,
          callsFrom: calls.length,
        },
      };
    }
  } else if (tasks[agentId]) {
    const task = tasks[agentId];
    // A resumed task's cost adds to what it cost before.
    const cost = (more: number | null) => (more === null ? task.costUsd : (task.costUsd ?? 0) + more);
    const updated: TaskState =
      event.type === "task_finished"
        ? {
            ...task,
            status: event.ok ? "finished" : "failed",
            report: event.report,
            costUsd: cost(event.cost_usd),
            queue: [],
            endedAt: event.at_ms ?? null,
          }
        : event.type === "task_paused"
          ? { ...task, status: "paused", report: event.progress, queue: [], endedAt: event.at_ms ?? null }
          : event.type === "queue_changed"
            ? { ...task, queue: event.messages }
            : event.type === "plan_updated"
              ? { ...task, plan: event.plan }
              : { ...task, entries: applyToEntries(task.entries, agentEvent, tasks, options) };
    tasks = { ...tasks, [agentId]: updated };
  }
  // Entries this event added start at it; earlier ones are already marked.
  const eventIndex = state.eventCount ?? 0;
  if (entries.length > 0 && entries.at(-1)!.event === undefined) {
    if (entries === state.entries) entries = [...entries];
    for (let i = entries.length - 1; i >= 0 && entries[i].event === undefined; i--) {
      entries[i] = { ...entries[i], event: eventIndex };
    }
  }
  return {
    ...state,
    planReviews,
    summary,
    entries,
    labelled: agentId === ROOT ? applyLabelled(state.labelled ?? null, event, entries) : (state.labelled ?? null),
    tasks,
    plan,
    calls,
    turnCallsFrom,
    breakdowns,
    busy,
    queue,
    browser,
    browserTabs,
    driver,
    preview,
    status,
    statusDetail,
    pause,
    eventCount: eventIndex + 1,
    waits: applyWait(state.waits ?? {}, agentEvent, now),
    sent: applySent(state.sent ?? null, agentEvent),
    knowledge: applyKnowledge(state.knowledge ?? emptyKnowledge, event),
  };
}

/** Marks a message as sent from this window, so its status line shows until its turn starts. */
export const markSent = (state: SessionState, text: string, now: number = Date.now()): SessionState => ({
  ...state,
  sent: { text, since: now, budget: null },
});

/** The sent message's budget question (`message`), or none; `null` forgets the message. */
export const updateSent = (state: SessionState, budget: string | null | undefined): SessionState => ({
  ...state,
  sent: budget === undefined || !state.sent ? null : { ...state.sent, budget },
});

/** Tokens a breakdown's request held: the categories, which add up to the reported size. */
export const breakdownUsed = (breakdown: ContextBreakdown): number =>
  breakdown.categories.reduce((sum, category) => sum + category.tokens, 0);

/** A token count as `12.3k` or `1.2M`, or as is below a thousand. */
export function formatTokens(n: number): string {
  const size = Math.abs(n);
  if (size >= 1e6) return `${(n / 1e6).toFixed(1)}M`;
  if (size >= 1e3) return `${(n / 1e3).toFixed(1)}k`;
  return String(n);
}

/** `12.3k / 32.8k tokens`, or `12.3k tokens` when the window is unknown. */
export function describeUse(breakdown: ContextBreakdown): string {
  const used = formatTokens(breakdownUsed(breakdown));
  return breakdown.contextWindow ? `${used} / ${formatTokens(breakdown.contextWindow)} tokens` : `${used} tokens`;
}

/** Marks a permission request answered, with the user's `decision` when this window made it. */
export function markAnswered(state: SessionState, requestId: number, decision?: PermissionDecision): SessionState {
  return {
    ...state,
    entries: state.entries.map((entry) =>
      entry.kind === "permission" && entry.requestId === requestId ? { ...entry, answered: true, ...(decision ? { decision } : {}) } : entry,
    ),
  };
}

/** The words an answered permission request shows for its outcome ("Answered" when it is not known). */
export function describeOutcome(entry: { decision?: PermissionOutcome; withdrawnReason?: string }): string {
  if (typeof entry.decision === "object") return "allow_always" in entry.decision ? "Always allowed" : "Denied with a comment";
  switch (entry.decision) {
    case "allow":
      return "Allowed";
    case "allow_for_session":
      return "Allowed for this session";
    case "allow_and_switch_mode":
      return "Allowed, and switched to auto mode";
    case "deny":
      return "Denied";
    case "withdrawn":
      return entry.withdrawnReason ? `Withdrawn: ${entry.withdrawnReason}` : "Withdrawn";
    default:
      return "Answered";
  }
}

export function markQuestionsAnswered(state: SessionState, requestId: number): SessionState {
  return {
    ...state,
    entries: state.entries.map((entry) =>
      entry.kind === "questions" && entry.requestId === requestId ? { ...entry, answered: true } : entry,
    ),
  };
}

export type Totals = { prompt: number; cached: number; completion: number; costUsd: number | null };

export function totals(calls: ModelCall[]): Totals {
  return calls.reduce<Totals>(
    (sum, call) => ({
      prompt: sum.prompt + call.usage.prompt_tokens,
      cached: sum.cached + call.usage.cached_tokens,
      completion: sum.completion + call.usage.completion_tokens,
      costUsd: call.costUsd === null ? sum.costUsd : (sum.costUsd ?? 0) + call.costUsd,
    }),
    { prompt: 0, cached: 0, completion: 0, costUsd: null },
  );
}

export const formatCost = (usd: number | null): string => (usd === null ? "—" : `$${usd.toFixed(4)}`);
export const formatCount = (n: number): string => n.toLocaleString();

/** What mods (`sessions:read`) see of each session: its agents and what each is doing now. */
export function snapshotSessions(
  sessions: SessionState[],
  environments: EnvironmentInfo[],
  environmentById: EnvironmentLookup,
): SessionSnapshot[] {
  return sessions.map((session) => {
    const waiting = (agentId: string) =>
      session.entries.some((entry) => entry.kind === "permission" && entry.agentId === agentId && !entry.answered);
    const rootStatus: AgentSnapshot["status"] = waiting(ROOT)
      ? "waiting"
      : session.busy || session.status === "working"
        ? "working"
        : "idle";
    const agents: AgentSnapshot[] = [{ agentId: ROOT, parentId: null, brief: "", status: rootStatus }];
    for (const task of Object.values(session.tasks)) {
      agents.push({
        agentId: task.taskId,
        parentId: ROOT,
        brief: task.brief,
        status:
          task.status === "running"
            ? waiting(task.taskId)
              ? "waiting"
              : "working"
            : task.status === "paused"
              ? "idle"
              : task.status,
      });
    }
    return {
      sessionId: session.summary.session_id,
      title: sessionTitle(session),
      projectDir: session.summary.project_dir,
      status: session.status,
      environmentId: session.summary.environment_id,
      archived: session.summary.archived,
      persistent: session.summary.persistent,
      pet: environmentById(environments, session.summary.environment_id)?.pet ?? null,
      createdAt: session.summary.created_at ?? null,
      agents,
    };
  });
}
