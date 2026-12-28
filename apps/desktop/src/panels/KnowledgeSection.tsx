// A subagent's knowledge-agent section in its view (docs/21-knowledge-agents.md): for a finished
// subagent a button that keeps it as a knowledge agent under a topic; for a kept one its badge and
// topic, what its card says (model, sources with the changed ones marked, what a question costs,
// how much of the last one was cached, outside material in its context), the questions asked of it
// with their asker, outcome and cost (and the answer as it is being written), an Ask box that puts a question to it as the user, and
// Retire. The logic is in knowledge.ts.

import { BookOpen, Send } from "lucide-react";
import { useId, useState } from "react";

import {
  KNOWLEDGE_BADGE,
  answerMarks,
  askerName,
  badgeTitle,
  canKeep,
  cardFacts,
  outcomeLabel,
  questionProblem,
  questionsFor,
  sourceLabel,
  topicProblem,
  usd,
  type SessionState,
  type TaskState,
} from "@imperium/client";
import { Badge, type BadgeTone, Notice } from "@imperium/ui";
import { Field } from "../components/Field";
import { Tooltip } from "../components/Tooltip";

type Props = {
  session: SessionState;
  task: TaskState;
  /** Keeps the finished subagent under a topic (`session.agent_knowledge`). */
  onKeep?: (taskId: string, topic: string) => Promise<unknown>;
  /** Makes it an ordinary subagent again. */
  onRetire?: (taskId: string) => Promise<unknown>;
  /** Asks it a question as the user (`session.agent_ask`); the answer arrives as events. */
  onAsk?: (taskId: string, question: string) => Promise<unknown>;
};

/** How a question's outcome is toned: answered is good, the failures are not, waiting is neutral. */
const OUTCOME_TONE: Record<string, BadgeTone> = {
  waiting: "neutral",
  answered: "ok",
  timeout: "warn",
  cancelled: "neutral",
  refused: "danger",
  failed: "danger",
};

export function KnowledgeSection({ session, task, onKeep, onRetire, onAsk }: Props) {
  const card = session.knowledge.cards[task.taskId];
  const archived = session.summary.archived;
  const [opening, setOpening] = useState(false);
  const [topic, setTopic] = useState("");
  const [question, setQuestion] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const reasonId = useId();

  const run = (action: () => Promise<unknown>, done?: () => void) => {
    setBusy(true);
    setError(null);
    action()
      .then(() => done?.())
      .catch((failure: unknown) => setError(failure instanceof Error ? failure.message : String(failure)))
      .finally(() => setBusy(false));
  };

  if (!card) {
    if (!canKeep(task.status, card) || !onKeep || archived) return null;
    const problem = topicProblem(topic);
    return (
      <section className="knowledge card" aria-label="Knowledge agent">
        {opening ? (
          <form
            className="knowledge-keep"
            onSubmit={(event) => {
              event.preventDefault();
              if (problem === null)
                run(
                  () => onKeep(task.taskId, topic.trim()),
                  () => setOpening(false),
                );
            }}
          >
            <Field label="What it knows about" className="knowledge-keep-field">
              <input
                value={topic}
                onChange={(event) => setTopic(event.target.value)}
                placeholder="The billing crate and its invoice rounding"
                autoFocus
              />
            </Field>
            <button type="submit" className="primary small" disabled={busy || problem !== null} aria-describedby={problem ? reasonId : undefined}>
              {busy ? "Keeping…" : "Keep"}
            </button>
            <button type="button" className="ghost small" onClick={() => setOpening(false)}>
              Cancel
            </button>
          </form>
        ) : (
          <Tooltip text="Other agents can then ask it questions instead of reading what it read again">
            <button type="button" className="ghost small" onClick={() => setOpening(true)}>
              <BookOpen aria-hidden="true" /> Keep as knowledge
            </button>
          </Tooltip>
        )}
        {/* Why Keep cannot run, in words under the form. */}
        {opening && problem && (
          <p className="muted knowledge-reason" id={reasonId}>
            {problem}
          </p>
        )}
        {error && <Notice tone="danger">{error}</Notice>}
      </section>
    );
  }

  const titles = Object.fromEntries(Object.values(session.tasks).map((other) => [other.taskId, other.title]));
  const questions = questionsFor(session.knowledge, task.taskId);
  const problem = questionProblem(question);
  const sources = card.sources;
  return (
    <section className="knowledge card" aria-label="Knowledge agent">
      <div className="knowledge-head">
        <Badge tone="accent" title={badgeTitle(card)}>
          {KNOWLEDGE_BADGE}
        </Badge>
        <span className="knowledge-topic">{card.topic}</span>
        {onRetire && !archived && (
          <Tooltip text="Stop keeping it as a knowledge agent; it stays a finished subagent">
            <button type="button" className="ghost small" disabled={busy} onClick={() => run(() => onRetire(task.taskId))}>
              {busy ? "Working…" : "Retire"}
            </button>
          </Tooltip>
        )}
      </div>
      <dl className="knowledge-facts">
        {cardFacts(card).map((fact) => (
          <div key={fact.label}>
            <dt>{fact.label}</dt>
            <dd>{fact.value}</dd>
          </div>
        ))}
      </dl>
      {sources.length > 0 && (
        <details className="knowledge-sources">
          <summary>Sources ({sources.length + card.more_sources})</summary>
          <ul>
            {sources.map((source) => (
              <li key={`${source.kind}:${source.target}`} className={source.stale ? "stale" : undefined}>
                {sourceLabel(source)}
              </li>
            ))}
            {card.more_sources > 0 && <li className="muted">and {card.more_sources} more</li>}
          </ul>
        </details>
      )}
      <h4 className="knowledge-questions-title">Questions</h4>
      {questions.length === 0 ? (
        <p className="muted">Nobody has asked it anything yet.</p>
      ) : (
        <ul className="knowledge-questions" aria-label="Questions asked of this agent">
          {questions.map((asked) => (
            <li key={asked.id}>
              <div className="knowledge-question-head">
                <span>{askerName(asked.from, titles)}</span>
                <Badge tone={OUTCOME_TONE[asked.outcome ?? "waiting"]}>{outcomeLabel(asked.outcome)}</Badge>
                {asked.costUsd !== null && <span className="muted">{usd(asked.costUsd)}</span>}
              </div>
              <p className="knowledge-question-text">{asked.text}</p>
              {asked.outcome === null && asked.forming && (
                // Not a live region: a screen reader is not told of every piece.
                <div aria-live="off">
                  <p className="muted">Still being written, not yet checked for outside material</p>
                  <p className="knowledge-answer">{asked.forming}</p>
                </div>
              )}
              {asked.answer && <p className="knowledge-answer">{asked.answer}</p>}
              {answerMarks(asked).length > 0 && <p className="muted">{answerMarks(asked).join(" · ")}</p>}
            </li>
          ))}
        </ul>
      )}
      {onAsk && !archived && (
        <form
          className="knowledge-ask"
          onSubmit={(event) => {
            event.preventDefault();
            if (problem === null)
              run(
                () => onAsk(task.taskId, question.trim()),
                () => setQuestion(""),
              );
          }}
        >
          <input
            className="field"
            value={question}
            onChange={(event) => setQuestion(event.target.value)}
            placeholder={`Ask ${task.title} a question`}
            aria-label={`Ask ${task.title} a question`}
          />
          <button type="submit" className="primary small" disabled={busy || problem !== null} aria-describedby={problem ? reasonId : undefined}>
            <Send aria-hidden="true" /> {busy ? "Working…" : "Ask"}
          </button>
        </form>
      )}
      {/* Why Ask cannot run, in words under the form. */}
      {onAsk && !archived && problem && (
        <p className="muted knowledge-reason" id={reasonId}>
          {problem}
        </p>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}
