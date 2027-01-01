// One transcript entry (EntryView), the agent's questions inside one, and the plan the agent keeps;
// the session panel and a subagent's view (AgentView) both draw with them.

import { GitBranch } from "lucide-react";
import { useId, useState, type ReactNode } from "react";
import type { BrowserSiteChoice, PermissionDecision, PermissionRule, Plan, Question } from "@imperium/protocol";
import { describeRule } from "../components/PermissionsEditor.tsx";
import { ApprovalCard, Badge, Notice, ThinkingBlock, ToolCall, ToolGroup, WorkLine, type AlwaysChoice, type ApprovalDecision } from "@imperium/ui";
import { ProgramCard } from "./ProgramCard.tsx";
import { IconButton } from "../components/IconButton.tsx";
import { describeOutcome, escapeHidden, formatCost, formatCount, splitSummary, type Entry, type TranscriptItem, type TranscriptView } from "@imperium/client";
import { SentAttachments } from "../components/AttachmentChips.tsx";
import { COMMENT_TARGET } from "./CommentLayer.tsx";
import { PlanReviewView } from "./PlanReview.tsx";
import { TranscriptMarkdown } from "./FileLink.tsx";
import { steeredLabel } from "../sessions/queue.ts";
import { ModelName } from "../components/ModelName.tsx";
import { SpeakButton } from "./SpeakButton.tsx";
import { toolEffectsScope } from "../components/ToolEffectsNote.tsx";
import { agentEffects, type ToolEffects } from "../sessions/toolEffects.ts";

/** A batch of questions from the agent; each starts at its recommended answer. */
function QuestionsView({
  entry,
  onAnswer,
}: {
  entry: Extract<Entry, { kind: "questions" }>;
  onAnswer: (requestId: number, answers: string[]) => void;
}) {
  const [answers, setAnswers] = useState<string[]>(() => entry.questions.map((question: Question) => question.recommended));
  // Not from the request id: Waiting on you and the session draw the same batch at once, and a
  // repeated id leaves the second field without its label.
  const inputId = useId();
  const setAnswer = (index: number, value: string) =>
    setAnswers((all) => all.map((answer, at) => (at === index ? value : answer)));
  return (
    <form
      className="questions"
      aria-label="Questions from the agent"
      onSubmit={(event) => {
        event.preventDefault();
        if (!entry.answered) onAnswer(entry.requestId, answers);
      }}
    >
      {entry.questions.map((question: Question, index: number) => (
        <div key={index} className="question">
          <label htmlFor={`${inputId}-${index}`}>{question.question}</label>
          {question.options.length > 0 && (
            <span className="buttons">
              {question.options.map((option) => (
                <button
                  type="button"
                  key={option}
                  className={answers[index] === option ? "primary" : ""}
                  disabled={entry.answered}
                  onClick={() => setAnswer(index, option)}
                >
                  {option}
                </button>
              ))}
            </span>
          )}
          <input
            className="field"
            id={`${inputId}-${index}`}
            value={answers[index] ?? ""}
            disabled={entry.answered}
            onChange={(event) => setAnswer(index, event.target.value)}
          />
          <span className="muted">Suggested: {question.recommended}</span>
        </div>
      ))}
      {entry.answered ? (
        <span className="muted">{entry.closedReason ? `Closed: ${entry.closedReason}` : "Answered"}</span>
      ) : (
        <button type="submit" className="primary">
          Send answers
        </button>
      )}
    </form>
  );
}

type PermissionEntry = Extract<Entry, { kind: "permission" }>;

/** The rules a request would save, by what each covers: its pattern, or the tool when it has none. */
const ruleNames = (rules: readonly PermissionRule[]) => rules.map((rule) => rule.pattern || rule.tool).join(", ");

/** What allowing for the session covers, in a sentence. */
function sessionScope(entry: PermissionEntry): string {
  // Only a daemon that predates `options` offers this for a command.
  if (entry.tool === "run_command") return "This exact command line runs again without asking until the session ends; any other command still asks.";
  if (entry.options && (entry.tool === "write_file" || entry.tool === "edit_file")) {
    return "Every file edit in the working folder runs without asking until the session ends. Edits elsewhere and protected files still ask.";
  }
  return `${entry.tool} runs without asking until the session ends.`;
}

/**
 * The ways to allow more than this once that the daemon offers for the request. One that predates
 * `options` takes a session allowance (unless capped) and the one rule it suggested. Without
 * `onAlwaysAllow` the session has no project to keep a rule in, and none is offered.
 */
function alwaysChoices(
  entry: PermissionEntry,
  capped: boolean,
  onRespond: (requestId: number, decision: PermissionDecision) => void,
  onAlwaysAllow?: (requestId: number, rule: PermissionRule) => void,
): AlwaysChoice[] {
  const { requestId, options, suggestedRules: rules = [], suggestedRule } = entry;
  const saves = (saved: readonly PermissionRule[]) =>
    `Adds to this environment's permissions (Settings → Permissions for global rules): ${saved.map(describeRule).join("; ")}`;
  const choices: AlwaysChoice[] = [];
  if (options?.includes("allow_always") && rules.length > 0 && onAlwaysAllow) {
    choices.push({ label: `Always allow ${ruleNames(rules)}`, description: saves(rules), onSelect: () => onRespond(requestId, { allow_always: { rules } }) });
  } else if (!options && suggestedRule && onAlwaysAllow) {
    choices.push({ label: `Always allow ${ruleNames([suggestedRule])}`, description: saves([suggestedRule]), onSelect: () => onAlwaysAllow(requestId, suggestedRule) });
  }
  if (options ? options.includes("allow_for_session") : !capped) {
    choices.push({ label: "Allow for this session", description: sessionScope(entry), onSelect: () => onRespond(requestId, "allow_for_session") });
  }
  if (options?.includes("allow_and_switch_mode")) {
    choices.push({
      label: "Allow and switch to auto mode",
      description: "A classifier then answers most requests for you. Your ask rules and destructive calls still ask.",
      onSelect: () => onRespond(requestId, "allow_and_switch_mode"),
    });
  }
  return choices;
}

/** Which of the card's outcomes an answered request shows; the words come from `describeOutcome`. */
function cardOutcome({ decision }: PermissionEntry): ApprovalDecision | "closed" {
  if (typeof decision === "object") return "allow_always" in decision ? "allow_always" : "deny";
  if (decision === "deny") return "deny";
  return decision === undefined || decision === "withdrawn" ? "closed" : "allow";
}

/** A permission request: the shared approval card, with the answers the daemon offers for it. */
function PermissionView({
  entry,
  capped,
  onRespond,
  onAlwaysAllow,
  agentName,
  toolEffects,
}: {
  entry: PermissionEntry;
  capped: boolean;
  onRespond: (requestId: number, decision: PermissionDecision, siteChoice?: BrowserSiteChoice) => void;
  onAlwaysAllow?: (requestId: number, rule: PermissionRule) => void;
  agentName: (agentId: string) => string;
  toolEffects?: ToolEffects;
}) {
  const { requestId, agentId, site } = entry;
  // A worker wrote its request's arguments: hidden characters are made visible.
  const { headline, body } = splitSummary(entry.worker ? escapeHidden(entry.summary) : entry.summary);
  // A website question has its own answers; rules and session allowances never apply to it.
  const offers = (choice: BrowserSiteChoice) => site?.choices.includes(choice) ?? false;
  const siteAlways: AlwaysChoice[] = [];
  if (site && offers("always")) {
    siteAlways.push({ label: `Always allow ${site.pattern}`, description: "Saved for this site until you remove it in Settings.", onSelect: () => onRespond(requestId, "allow", "always") });
  }
  if (site && offers("never")) {
    siteAlways.push({ label: `Never allow ${site.pattern}`, description: "Refuses this call and every later one on this site until you remove it in Settings.", onSelect: () => onRespond(requestId, "deny", "never") });
  }
  return (
    <ApprovalCard
      label="Permission request"
      origin={
        (agentId !== "root" || entry.worker) && (
          <>
            {agentId !== "root" && (
              <Badge tone="accent" title={agentId}>
                {agentName(agentId)}
              </Badge>
            )}
            {entry.worker && <Badge tone="accent">on {escapeHidden(entry.worker)}</Badge>}
          </>
        )
      }
      summary={
        <>
          Allow <strong>{headline}</strong>?
        </>
      }
      command={body}
      scope={entry.answered ? undefined : toolEffectsScope(agentEffects(agentId, toolEffects))}
      always={site ? siteAlways : alwaysChoices(entry, capped, onRespond, onAlwaysAllow)}
      answered={entry.answered ? cardOutcome(entry) : null}
      decisionText={entry.answered ? describeOutcome(entry) : undefined}
      onAllow={() => onRespond(requestId, "allow", offers("allow_once") ? "allow_once" : undefined)}
      onDeny={() => onRespond(requestId, "deny", offers("deny_once") ? "deny_once" : undefined)}
      onDenyWithComment={
        entry.options?.includes("deny_with_comment") ? (comment) => onRespond(requestId, { deny: { comment } }) : undefined
      }
    />
  );
}

/** One item of a transcript at a level (`transcriptItems`): a line that folds calls or a turn's
 * work, a program's card, a call's row, or whatever `draw` makes of an entry. */
export function TranscriptRow({ item, level, draw }: { item: TranscriptItem<Entry>; level: TranscriptView; draw: (entry: Entry) => ReactNode }) {
  const verbose = level === "verbose";
  switch (item.kind) {
    case "tools":
      return <ToolGroup calls={item.calls} />;
    case "program":
      return <ProgramCard program={item.program} calls={item.calls} open={verbose} />;
    case "work":
      return <WorkLine work={item.work}>{() => item.items.map((inner) => <TranscriptRow key={inner.index} item={inner} level={level} draw={draw} />)}</WorkLine>;
    case "entry":
      return item.entry.kind === "tool" ? <ToolCall entry={item.entry} open={verbose} /> : draw(item.entry);
  }
}

/** One transcript entry; the session panel and a subagent's view (AgentView) both draw with it. */
export function EntryView({
  entry,
  pending = false,
  rendered,
  onRespond,
  onAlwaysAllow,
  onAnswer,
  onOpenAgent,
  agentName = (id) => id,
  onBranch,
  capped = false,
  toolEffects,
}: {
  entry: Entry;
  pending?: boolean;
  rendered: boolean;
  /** The session is capped (review wake): an approval covers one call and cannot be kept for the session. */
  capped?: boolean;
  /** What the own tools of the session's harness can do, said on the main agent's permission requests; a subagent's say it is not known. */
  toolEffects?: ToolEffects;
  onRespond: (requestId: number, decision: PermissionDecision, siteChoice?: BrowserSiteChoice) => void;
  onAlwaysAllow?: (requestId: number, rule: PermissionRule) => void;
  onAnswer: (requestId: number, answers: string[]) => void;
  onOpenAgent?: (agentId: string) => void;
  /** A subagent's title by id, for lines that mention one. */
  agentName?: (agentId: string) => string;
  /** Branches the conversation from this message (hover action); not offered without it. */
  onBranch?: (eventIndex: number) => void;
}) {
  const branch = (title: string) =>
    onBranch &&
    entry.event !== undefined && (
      <IconButton
        icon={GitBranch}
        label="Branch from here"
        tooltip={title}
        size="sm"
        className="message-action"
        onClick={() => onBranch(entry.event!)}
      />
    );
  switch (entry.kind) {
    case "user":
      return (
        <div className="message user prose">
          {branch("Branch from here: continue a copy of the conversation as it was before this message, with the message ready to edit")}
          {entry.attachments && <SentAttachments attachments={entry.attachments} />}
          {entry.text}
        </div>
      );
    case "steer":
      return (
        <div className="message user steer prose" title="Steered: joined the running turn here">
          <span className="steer-label">{pending ? "Steering…" : steeredLabel(entry.paused)}</span>
          {entry.attachments && <SentAttachments attachments={entry.attachments} />}
          {entry.text}
        </div>
      );
    case "assistant":
      return (
        <div className="message assistant prose" {...{ [COMMENT_TARGET]: "" }}>
          {branch("Branch from here: continue a copy of the conversation up to this reply")}
          <SpeakButton event={entry.event} text={entry.text} />
          {entry.interrupted && <span className="muted">Interrupted by steering</span>}
          {rendered ? <TranscriptMarkdown>{entry.text}</TranscriptMarkdown> : <pre>{entry.text}</pre>}
        </div>
      );
    case "thinking":
      return <ThinkingBlock entry={entry} />;
    case "tool":
      return <ToolCall entry={entry} />;
    case "task":
      return (
        <div className="task-line" title={`${entry.taskId}\n${entry.brief}`}>
          →{" "}
          {onOpenAgent ? (
            <button type="button" className="link task-open" onClick={() => onOpenAgent(entry.taskId)}>
              {entry.title}
            </button>
          ) : (
            <strong>{entry.title}</strong>
          )}{" "}
          <span className="muted">
            {entry.taskId} · <ModelName name={entry.model} />
          </span>
        </div>
      );
    case "permission":
      return (
        <PermissionView entry={entry} capped={capped} onRespond={onRespond} onAlwaysAllow={onAlwaysAllow} agentName={agentName} toolEffects={toolEffects} />
      );
    case "plan_review":
      return <PlanReviewView entry={entry} />;
    case "questions":
      return <QuestionsView entry={entry} onAnswer={onAnswer} />;
    case "turn":
      return (
        <p className="turn-summary">
          {formatCount(entry.usage.prompt_tokens)} in ({formatCount(entry.usage.cached_tokens)} cached) ·{" "}
          {formatCount(entry.usage.completion_tokens)} out · {formatCost(entry.costUsd)} · {entry.steps} model calls
        </p>
      );
    case "error":
      return (
        <Notice tone="danger" title="Turn failed" className="entry-notice">
          {entry.message}
        </Notice>
      );
    case "harness":
      return (
        <details className="message">
          <summary>
            Harness {escapeHidden(entry.name)} v{entry.version} written by the model
          </summary>
          <p>{escapeHidden(entry.description)}</p>
          {entry.diagnostics.length > 0 && <pre className="approval-card-command">{escapeHidden(entry.diagnostics.join("\n"))}</pre>}
          <pre className="approval-card-command" tabIndex={0}>
            {escapeHidden(entry.source)}
          </pre>
        </details>
      );
    case "notice":
      return (
        <Notice tone="info" className="entry-notice">
          {entry.message}
        </Notice>
      );
    case "suggestion":
      return null;
  }
}

const STEP_MARK: Record<Plan["steps"][number]["status"], string> = {
  pending: "○",
  in_progress: "▸",
  done: "✓",
  blocked: "!",
  skipped: "–",
};

export function PlanView({ plan }: { plan: Plan }) {
  const done = plan.steps.filter((step) => step.status === "done").length;
  return (
    <details className="plan" open>
      <summary>
        Plan{plan.goal ? `: ${plan.goal}` : ""}{" "}
        <span className="muted">
          {done}/{plan.steps.length}
        </span>
      </summary>
      <ol>
        {plan.steps.map((step, index) => (
          <li key={index} className={`step ${step.status}`}>
            <span className="mark">{STEP_MARK[step.status]}</span> {step.title}
            {step.depends_on.length > 0 && <span className="muted"> · after {step.depends_on.join(", ")}</span>}
            {step.owner && <span className="muted"> · {step.owner}</span>}
            {step.acceptance && <div className="muted">Done when: {step.acceptance}</div>}
          </li>
        ))}
      </ol>
      {plan.assumptions.length > 0 && <PlanNotes title="Assumptions" items={plan.assumptions} />}
      {plan.open_questions.length > 0 && <PlanNotes title="Open questions" items={plan.open_questions} />}
    </details>
  );
}

function PlanNotes({ title, items }: { title: string; items: string[] }) {
  return (
    <div className="muted">
      {title}:
      <ul>
        {items.map((item, index) => (
          <li key={index}>{item}</li>
        ))}
      </ul>
    </div>
  );
}
