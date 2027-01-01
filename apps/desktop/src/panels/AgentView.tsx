// A subagent's log in the main session panel, in place of the root's transcript: a breadcrumb
// back to the session ("← <session> / <subagent>"), its plan, its transcript drawn exactly as the
// root's (turns, steering, replies, tool calls and groups of them), permission requests it waits
// on, and a composer that messages it directly. While it runs, queued messages wait and a steer
// appears in its conversation immediately. A finished or paused subagent takes the message as a
// follow-up that continues its kept conversation.

import { ArrowLeft, CircleX, Play } from "lucide-react";
import { useEffect, useMemo, useState } from "react";

import type { Attachment, PermissionDecision, PermissionRule, RuntimeInstallJob, SendMode } from "@imperium/protocol";

import { JumpToLatest } from "../components/JumpToLatest";
import { ModelName } from "../components/ModelName";
import { Menu } from "../components/Menu";
import { Notice } from "@imperium/ui";
import { useKeptPlace, useTranscriptLevel } from "../sessions/transcriptLevel";
import { WaitLine } from "../components/WaitLine";
import {
  type DaemonClient,
  RESUME_TEXT,
  agentComposerHint,
  formatElapsed,
  taskElapsed,
  agentName,
  formatCost,
  sessionTitle,
  type SessionState,
  type TaskState,
  groupToolRuns,
  transcriptItems,
  type TranscriptItem,
  type TranscriptView,
  describeWait,
  type Residency,
} from "@imperium/client";
import { pendingSteers, queuedAfterTurn, type QueueChange } from "../sessions/queue";
import { useSettings } from "../settings/settings";
import { isStopped, shownTaskStatus } from "../sessions/stop";
import { useFollowScroll } from "../sessions/useFollowScroll";
import { modelName, useModelNames } from "../models/modelNames";
import { useNow } from "./AgentsPanel";
import { Composer } from "./Composer";
import { KnowledgeSection } from "./KnowledgeSection";
import { QueueView } from "./QueueView";
import { EntryView, PlanView, TranscriptRow } from "./SessionEntries";

type Props = {
  session: SessionState;
  task: TaskState;
  /** Back to the root's transcript. */
  onBack: () => void;
  /** Messages the subagent: queued or steering while it runs, a follow-up once it has finished. */
  onSend: (text: string, mode: SendMode, attachments: Attachment[]) => Promise<boolean>;
  /** Edits, removes, or steers a message waiting for the subagent. */
  onChangeQueued: (id: string, change: QueueChange) => void;
  onRespond: (requestId: number, decision: PermissionDecision) => void;
  onAlwaysAllow?: (requestId: number, rule: PermissionRule) => void;
  onAnswer: (requestId: number, answers: string[]) => void;
  /** Resumes a paused subagent (`session.agent_resume`). */
  onResume?: (taskId: string, text: string) => Promise<unknown>;
  /** Ends a paused subagent (`session.agent_cancel`). */
  onCancel?: (taskId: string) => Promise<unknown>;
  /** Keeps the finished subagent as a knowledge agent, retires it, or asks it (knowledge.ts). */
  onKeep?: (taskId: string, topic: string) => Promise<unknown>;
  onRetire?: (taskId: string) => Promise<unknown>;
  onAsk?: (taskId: string, question: string) => Promise<unknown>;
  /** Stops the session's work, from the subagent's status line. */
  onStop?: () => void;
  client?: DaemonClient | null;
  offline: boolean;
  runtimeInstall?: RuntimeInstallJob | null;
  /** The latest `model.residency` move made for each local model, which the status line words. */
  residency?: Residency;
};

export function AgentView(props: Props) {
  const { session, task, onBack, onSend, onChangeQueued, onKeep, onRetire, onAsk, client = null,
    offline, runtimeInstall = null, residency = {} } = props;
  const settings = useSettings();
  const aliases = useModelNames();
  const [busyAction, setBusyAction] = useState(false);
  const running = task.status === "running";
  const { level, announcement } = useTranscriptLevel(session.summary.session_id, settings.transcriptView, settings.shortcuts);
  const items = useMemo(() => transcriptItems(task.entries, level, { running }), [task.entries, level, running]);
  const now = useNow(running);
  const archived = session.summary.archived;
  const stopped = isStopped(session);
  const status = shownTaskStatus(task.status, stopped);
  const elapsed = taskElapsed(task, now);
  const paused = task.status === "paused";
  // Permission requests from this subagent wait in the session's list; they are answered here too.
  const requests = session.entries.filter(
    (entry) => entry.kind === "permission" && entry.agentId === task.taskId && !entry.answered,
  );
  const wait =
    running && !stopped && !archived
      ? describeWait({
          wait: session.waits[task.taskId],
          install: runtimeInstall,
          residency,
          name: (id) => modelName(aliases, id),
        })
      : null;

  // Follows the subagent's newest output until the reader scrolls up.
  const last = task.entries.at(-1);
  const follow = useFollowScroll({
    // Alike at every level, so that changing the level counts nothing as new.
    count: groupToolRuns(task.entries).length + requests.length,
    activity: `${task.entries.length}:${last && "text" in last ? last.text.length : 0}:${requests.length}`,
    enabled: settings.autoScroll,
    resetKey: `${session.summary.session_id}/${task.taskId}`,
  });
  useKeptPlace(follow.ref, level, follow.showJump);
  const send: Props["onSend"] = (text, mode, attachments) => {
    follow.resume();
    return onSend(text, mode, attachments);
  };
  const queued = queuedAfterTurn(task.queue);

  // Escape (outside a text field) goes back to the session.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      const target = event.target as HTMLElement | null;
      if (target && (target.closest("input, textarea, select, [role=menu], [role=dialog]") || target.isContentEditable)) return;
      onBack();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onBack]);

  const act = (action: () => Promise<unknown>) => {
    setBusyAction(true);
    action()
      .catch(() => {})
      .finally(() => setBusyAction(false));
  };

  return (
    <div className="session agent-view">
      <AgentHeader {...props} {...{ archived, stopped, running, paused, status, busyAction, act }} />

      {task.plan && <PlanView plan={task.plan} />}

      <KnowledgeSection session={session} task={task} onKeep={onKeep} onRetire={onRetire} onAsk={onAsk} />

      <span className="visually-hidden" aria-live="polite">{announcement}</span>
      <AgentTranscript {...props} {...{ items, level, requests, wait, userMarkdown: settings.renderMarkdown, follow, running, stopped, paused }} />
      <JumpToLatest follow={follow} />

      {queued.length > 0 && <QueueView queue={queued} busy={running} onChange={onChangeQueued} />}

      <Composer
        sessionId={session.summary.session_id}
        draftKey={`${session.summary.session_id}/${task.taskId}`}
        busy={running}
        hidden={archived}
        client={client}
        placeholder={agentComposerHint(task.title, task.status, settings.sendKey === "enter")}
        onSend={send}
        offline={offline}
      />

      <AgentFooter task={task} elapsed={elapsed} />
    </div>
  );
}

type AgentHeaderProps = Pick<Props, "session" | "task" | "onBack" | "onResume" | "onCancel"> & {
  archived: boolean;
  stopped: boolean;
  running: boolean;
  paused: boolean;
  status: ReturnType<typeof shownTaskStatus>;
  busyAction: boolean;
  act: (action: () => Promise<unknown>) => void;
};

function AgentHeader({ session, task, onBack, onResume, onCancel, archived, stopped, running,
  paused, status, busyAction, act }: AgentHeaderProps) {
  return (
    <header className="session-top">
      <div className="session-head">
        <nav className="agent-crumbs" aria-label="Breadcrumb">
          <button
            type="button"
            className="ghost agent-back"
            onClick={onBack}
            title="Back to the session (Esc)"
            aria-label={`Back to ${sessionTitle(session)}`}
          >
            <ArrowLeft aria-hidden="true" />
            <span className="agent-crumb-session">{sessionTitle(session)}</span>
          </button>
          <span className="agent-crumb-separator" aria-hidden="true">
            /
          </span>
          <h3 className="session-title" title={`${task.title} (${task.taskId})`} aria-current="page">
            {task.title}
          </h3>
        </nav>
        <span
          className={`badge ${status}`}
          title={stopped && running ? "Halted while the session is stopped" : undefined}
        >
          {status}
        </span>
        {paused && onResume && !archived && (
          <button
            type="button"
            className="primary small"
            disabled={busyAction}
            onClick={() => act(() => onResume(task.taskId, RESUME_TEXT))}
            title="Resume from where it paused, with its saved conversation"
          >
            <Play aria-hidden="true" /> {busyAction ? "Working…" : "Resume"}
          </button>
        )}
        {paused && onCancel && !archived && (
          <Menu
            label={`More for ${task.title}`}
            items={[
              {
                label: "Cancel",
                icon: CircleX,
                danger: true,
                disabled: busyAction,
                reason: busyAction ? "wait for the action in progress" : undefined,
                title: "End it without resuming",
                onSelect: () => act(() => onCancel(task.taskId)),
              },
            ]}
          />
        )}
      </div>
    </header>
  );
}

type AgentTranscriptProps = Pick<Props, "session" | "task" | "onRespond" | "onAlwaysAllow" | "onAnswer" | "onStop"> & {
  items: TranscriptItem<SessionState["entries"][number]>[];
  level: TranscriptView;
  requests: SessionState["entries"];
  wait: ReturnType<typeof describeWait>;
  userMarkdown: boolean;
  follow: ReturnType<typeof useFollowScroll>;
  running: boolean;
  stopped: boolean;
  paused: boolean;
};

function AgentTranscript({ session, task, onRespond, onAlwaysAllow, onAnswer, onStop,
  items, level, requests, wait, userMarkdown, follow, running, stopped, paused }: AgentTranscriptProps) {
  const name = (id: string) => agentName(session, id);
  return (
    <div className="conversation" aria-live="polite" ref={follow.ref}>
      {items.map((item) => (
        <TranscriptRow
          key={item.index}
          item={item}
          level={level}
          draw={(entry) => (
            <EntryView entry={entry} rendered={userMarkdown} onRespond={onRespond} onAlwaysAllow={onAlwaysAllow} onAnswer={onAnswer} agentName={name} />
          )}
        />
      ))}
      {pendingSteers(task.queue).map((message) => (
        <EntryView
          key={`pending-steer-${message.id}`}
          pending
          entry={{
            kind: "steer",
            text: message.text,
            paused: [],
            ...(message.attachments?.length ? { attachments: message.attachments } : {}),
          }}
          rendered={userMarkdown}
          onRespond={onRespond}
          onAnswer={onAnswer}
          agentName={name}
        />
      ))}
      {requests.map((entry, index) => (
        <EntryView
          key={`request-${index}`}
          entry={entry}
          rendered={userMarkdown}
          onRespond={onRespond}
          onAlwaysAllow={onAlwaysAllow}
          onAnswer={onAnswer}
          agentName={name}
        />
      ))}
      {wait ? (
        <WaitLine view={wait} onStop={onStop} />
      ) : (
        running && !stopped && <p className="working">Working…</p>
      )}
      {task.status === "failed" && task.report && (
        <Notice tone="danger" className="entry-notice">
          {task.report}
        </Notice>
      )}
      {paused && (
        <Notice tone="info" className="entry-notice">
          Paused for a steering message to the root agent. Resume it, message it to re-brief it, or cancel it.
        </Notice>
      )}
    </div>
  );
}

function AgentFooter({ task, elapsed }: { task: TaskState; elapsed: ReturnType<typeof taskElapsed> }) {
  return (
    <footer className="session-footer" aria-label="Subagent status">
      <span className="muted agent-footer-id" title={task.brief}>
        {task.taskId} · <ModelName name={task.model} />
      </span>
      <span className="session-footer-spacer" />
      {elapsed !== null && <span className="muted">{formatElapsed(elapsed)}</span>}
      <span className="session-cost muted" title="Subagent cost">
        {formatCost(task.costUsd)}
      </span>
    </footer>
  );
}
