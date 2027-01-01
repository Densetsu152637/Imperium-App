// The main session panel: the title and status at the top, then the conversation, the composer,
// and under it a footer with the model selector (and the Ratio profile it runs, if any) at the left and the context meter at the right.
// The meter opens the context breakdown, session totals, and outputs above the composer; the
// options button opens Markdown rendering and the usage-limit policy there. Beside the meter, a
// small budget mark shows when a budget over the session (its environment, endpoint, or model, or
// all usage) has passed an alert threshold.

import { useEffect, useId, useMemo, useState } from "react";
import { useConfirm } from "@imperium/ui";
import type {
  HostedPreview,
  BudgetStatus,
  LocalModelRow,
  ModelRow,
  PermissionDecision,
  PermissionRule,
  ResumePolicy,
  RuntimeInfo,
  RuntimeInstallJob,
  SessionControlResult,
} from "@imperium/protocol";
import { type ProjectIcons } from "../environments/projectIcons";
import { entryForEvent } from "../sessions/sessionSearch";
import { JumpToLatest } from "../components/JumpToLatest";
import { useFollowScroll } from "../sessions/useFollowScroll";
import { modelName, useModelNames } from "../models/modelNames";
import {
  type DaemonClient,
  ROOT,
  formatResumeTime,
  totals,
  type SessionState,
  authoredPackages,
  transcriptItemForEntry,
  groupToolRuns,
  transcriptItems,
  type TranscriptItem,
  describeWait,
  type Residency,
} from "@imperium/client";
import { type SessionMode } from "../sessions/sessionMode";
import { SessionComposer } from "./SessionComposer";
import { CommentLayer } from "./CommentLayer";
import type { BudgetDecision } from "../app/sessions/sendAttempts";
import type { ComposerCommand, ComposerSend } from "./composerDelivery";
import { PullRequestCard } from "./PullRequestCard";
import { type Effort, type PermissionMode } from "./ModelSelect";
import { formatShortcut } from "../commands/registry";
import { useSettings } from "../settings/settings";
import { bindingFor, isCapturing, triggers } from "../settings/shortcuts";
import { canStop, isStopped } from "../sessions/stop";
import { queuedAfterTurn, type QueueChange } from "../sessions/queue";
import type { ToolEffects } from "../sessions/toolEffects";
import { QueueView } from "./QueueView";
import { RequestList } from "./RequestList";
import { FinishedTasks } from "./FinishedTasks";
import { PlanView } from "./SessionEntries";
import { HarnessInspector } from "./HarnessInspector";
import { HandoverControls } from "./HandoverControls";
import { LabelledBanner } from "./LabelledBanner";
import { SessionHeader, SessionNotices, SessionNotes, SessionTranscript } from "./SessionPanelSections";
import { SessionDrawer, SessionFooter, type SessionDrawerName } from "./SessionPanelControls";
import { useKeptPlace, useTranscriptLevel } from "../sessions/transcriptLevel";

export type SessionPanelProps = {
  session: SessionState;
  icons: ProjectIcons;
  /** Sends a message: `queue` starts a turn, or waits while one runs; `steer` joins the running turn. */
  onSend: ComposerSend;
  /** A slash command: has the daemon send its built-in prompt (`session.builtin`). */
  onCommand?: ComposerCommand;
  /** Edits, removes, or steers a queued message (`session.queue`). */
  onChangeQueued: (id: string, change: QueueChange) => void;
  onRespond: (requestId: number, decision: PermissionDecision) => void;
  /** Saves `rule` (an allow rule the daemon suggested) and allows the request. */
  onAlwaysAllow?: (requestId: number, rule: PermissionRule) => void;
  /** One answer per question, in order. */
  onAnswer: (requestId: number, answers: string[]) => void;
  /** Resolves once the daemon accepted the policy. */
  onSetResumePolicy: (policy: ResumePolicy) => Promise<void>;
  onResumeNow: () => void;
  /** Stops all of the session's work (`true`) or resumes it (`false`): `session.control` `stop` / `resume`. */
  onStop: (stop: boolean) => void;
  /** The model table (`models.list`), offered in the model selector. */
  models: ModelRow[];
  /** Local models found in the model folders (`models.local`), offered after the table. */
  localModels: LocalModelRow[];
  /** The llama.cpp runtime (`models.local`), so choosing a llama.cpp model without one warns first. */
  localRuntime?: RuntimeInfo | null;
  /** Opens the model dialog's Local models page. */
  onOpenLocalModels?: () => void;
  /** Switches the session's model; resolves with the daemon's answer, rejects with its reason. */
  onSetModel: (model: string, ask?: (preview: HostedPreview) => Promise<boolean>) => Promise<SessionControlResult>;
  /** Sets the session's reasoning effort; rejects with the daemon's reason. */
  onSetEffort?: (effort: Effort) => Promise<SessionControlResult>;
  /** Switches the session between chat and code; rejects with the daemon's reason. */
  onSetSessionMode?: (mode: SessionMode) => Promise<SessionControlResult>;
  /** Sets the session's permission mode; rejects with the daemon's reason. */
  onSetPermissionMode?: (mode: PermissionMode) => Promise<SessionControlResult>;
  /** For answering model download suggestions and following their downloads. */
  client?: DaemonClient | null;
  /** Resumes an archived session. */
  onUnarchive?: () => void;
  /** Where every budget stands (`budgets.get`), for the indicator beside the context meter. */
  budgets?: BudgetStatus[];
  /** Scrolls to the entry holding this history event (a session search hit); `nonce` repeats it. */
  focusEvent?: { index: number; nonce: number } | null;
  /** llama.cpp being installed, named in the status line while a model waits to load. */
  runtimeInstall?: RuntimeInstallJob | null;
  /** The latest `model.residency` move made for each local model, which the status line words. */
  residency?: Residency;
  /** What the own tools of the session's harness can do, said on its permission requests. */
  toolEffects?: ToolEffects;
  /** Answers the status line's budget question: send the waiting message anyway, or drop it. */
  budgetPrompts?: readonly BudgetDecision[];
  /** Opens a subagent's log in this panel (from its line in the transcript). */
  onOpenAgent?: (agentId: string) => void;
  /** Branches the conversation at a history event (`session.branch`): a copy up to there, as a new session. */
  onBranch?: (eventIndex: number) => void;
  /** A handed-over session is back: its history holds turns this window never saw. */
  onHandoverReturned?: () => void;
  /** Starts a comparison of the same message on several models (`session.compare`); rejects with the daemon's reason. */
  onCompare?: (models: string[], message: string) => Promise<void>;
  /** Opens another session (the one this was branched from). */
  onOpenSession?: (sessionId: string) => void;
  /** Opens the side-by-side view of the comparison this session is a branch of. */
  onViewComparison?: () => void;
  /** Opens the merge dialog for this branch (`session.merge`): shown for a branch with a worktree of its own. */
  onMerge?: () => void;
  /** Text to put in the composer (a branched-from message to edit); `nonce` repeats it. */
  prefill?: { text: string; nonce: number } | null;
  /** The title of a session, for naming the one this was branched from. */
  titleOf?: (sessionId: string) => string | null;
  /** The daemon is unreachable: Send is disabled and says why. */
  offline?: boolean;
};

/** What the footer has opened above the composer. */
type Drawer = SessionDrawerName | null;

export function SessionPanel(props: SessionPanelProps) {
  const { session, onStop, onSend, onCommand, onChangeQueued, focusEvent = null, client = null,
    runtimeInstall = null, residency = {}, prefill = null, offline = false } = props;
  const aliases = useModelNames();
  const settings = useSettings();
  const [rendered, setRendered] = useState(settings.renderMarkdown);
  const [drawer, setDrawer] = useState<Drawer>(null);
  const drawerId = useId();
  useEffect(() => setRendered(settings.renderMarkdown), [settings.renderMarkdown]);
  const entryCount = session.entries.length;
  const last = session.entries.at(-1);
  const lastLength = last && "text" in last ? last.text.length : 0;
  const sessionId = session.summary.session_id;
  // An imported session's requests can never be answered here, so the open ones are not shown.
  const imported = !!session.summary.imported_from;
  const entries = useMemo(
    () => (imported ? session.entries.filter((entry) => (entry.kind !== "permission" && entry.kind !== "questions") || entry.answered) : session.entries),
    [session.entries, imported],
  );
  const { level, announcement } = useTranscriptLevel(sessionId, settings.transcriptView, settings.shortcuts);
  const items = useMemo(() => transcriptItems(entries, level, { running: session.busy }), [entries, level, session.busy]);

  // Follows the newest output until the reader scrolls up. New items are counted alike at every
  // level, so that changing the level adds none.
  const count = useMemo(() => groupToolRuns(entries).length, [entries]);
  const follow = useFollowScroll({
    count,
    activity: `${entryCount}:${lastLength}`,
    enabled: settings.autoScroll,
    resetKey: sessionId,
    keepPlace: true,
  });
  const conversation = follow.ref;

  useKeptPlace(conversation, level, follow.showJump);

  useSessionSearchFocus(session, entries, items, focusEvent, follow);

  const sum = totals(session.calls);
  const archived = session.summary.archived;
  const toggle = (next: Exclude<Drawer, null>) => setDrawer((open) => (open === next ? null : next));
  const stopped = isStopped(session);
  const runningTasks = Object.values(session.tasks).filter((task) => task.status === "running").length;
  const stoppable = !archived && canStop(session, runningTasks);
  // The stopped banner takes the place of the running agent's wait.
  const described = archived
    ? null
    : describeWait({
        wait: session.waits[ROOT],
        sent: session.sent,
        pause:
          session.pause && !stopped
            ? { cause: session.pause.cause, until: session.pause.untilMs > 0 ? formatResumeTime(session.pause.untilMs) : null }
            : null,
        install: runtimeInstall,
        residency,
        name: (id) => modelName(aliases, id),
      });
  const stopKeys = formatShortcut(bindingFor(settings.shortcuts, "session.stop"));
  const wait = stopped ? null : described;
  useSessionStopShortcut(settings.shortcuts, { stopped, stoppable, archived, onStop });

  const [hostedDialog, confirm] = useConfirm();
  // Provider and model names are text in the dialog, never markup.
  const askHosted = (preview: HostedPreview) =>
    confirm({
      title: `Hosted: ${preview.provider}`,
      body: preview.lines.join("\n"),
      confirmLabel: `Use ${preview.model}`,
      cancelLabel: "Stay local",
    });
  const picking = { ...props, onSetModel: (model: string) => props.onSetModel(model, askHosted) };
  const queued = queuedAfterTurn(session.queue);

  return (
    <div className="session">
      {hostedDialog}
      <SessionHeader {...props} {...{ stoppable, stopped, stopKeys }} />

      <SessionNotes {...props} archived={archived} />

      <PullRequestCard
        sessionId={sessionId}
        url={session.summary.pull_request_url ?? null}
        archived={archived}
        client={client}
      />

      <LabelledBanner
        key={sessionId}
        sessionId={sessionId}
        labelled={session.labelled}
        onBranch={archived ? undefined : props.onBranch}
      />

      {client && session.summary.harness && session.summary.harness.name !== "native" && (
        <HarnessInspector key={`harness-${sessionId}`} sessionId={sessionId} harness={session.summary.harness.name} client={client} />
      )}

      {client && client.daemon?.server !== true && !archived && !session.summary.imported_from && (
        <HandoverControls key={`handover-${sessionId}`} sessionId={sessionId} away={session.summary.away ?? null} onReturned={props.onHandoverReturned} />
      )}

      {session.plan && <PlanView plan={session.plan} />}

      <FinishedTasks
        key={sessionId}
        sessionId={sessionId}
        revision={`${entryCount}:${runningTasks}:${described ? "busy" : "idle"}`}
        client={client}
      />

      <span className="visually-hidden" aria-live="polite">{announcement}</span>
      <SessionTranscript {...picking} {...{ items, level, conversation, rendered, archived, wait, stoppable }} />
      <JumpToLatest follow={follow} />
      <CommentLayer sessionId={sessionId} container={conversation} />

      <SessionNotices {...props} archived={archived} stopped={stopped} />
      {queued.length > 0 && <QueueView queue={queued} busy={session.busy} onChange={onChangeQueued} />}
      {client && !archived && !session.summary.imported_from && (
        <RequestList key={`requests-${sessionId}`} summary={session.summary} client={client} revision={`${entryCount}:${session.busy}`} />
      )}

      {drawer && (
        <SessionDrawer {...props} {...{ drawer, drawerId, rendered, setRendered, sum }} close={() => setDrawer(null)} />
      )}

      <SessionComposer
        sessionId={sessionId}
        busy={session.busy}
        hidden={archived}
        client={client}
        enterSends={settings.sendKey === "enter"}
        onSend={onSend}
        onCommand={onCommand}
        onFollow={follow.resume}
        prefill={prefill}
        offline={offline}
      />

      <SessionFooter {...picking} {...{ archived, drawer, drawerId, toggle, sum, onCommand }} />
    </div>
  );
}

function useSessionSearchFocus(
  session: SessionState, entries: SessionState["entries"], items: TranscriptItem<SessionState["entries"][number]>[],
  focusEvent: SessionPanelProps["focusEvent"], follow: ReturnType<typeof useFollowScroll>,
) {
  const conversation = follow.ref;
  const sessionId = session.summary.session_id;
  // A search hit: after any scroll to the end, bring its entry into view and mark it briefly.
  useEffect(() => {
    if (!focusEvent) return;
    const frame = window.requestAnimationFrame(() => {
      const index = entryForEvent(
        entries.map((entry) => entry.event),
        focusEvent.index,
      );
      // A hit on an entry folded into a line lands on that line.
      const item = index === null ? null : transcriptItemForEntry(items, index, entries.length);
      // The list of authored harnesses, when there is one, stands before the first item.
      const before = authoredPackages(session.entries).length > 0 ? 1 : 0;
      const target = item === null ? null : conversation.current?.children.item(item + before);
      if (!(target instanceof HTMLElement)) return;
      // The reader is looking at the hit now, not the newest output.
      follow.release();
      target.scrollIntoView({ block: "center" });
      target.classList.add("search-focus");
      window.setTimeout(() => target.classList.remove("search-focus"), 2000);
    });
    return () => window.cancelAnimationFrame(frame);
    // Only a new hit (or another session) scrolls; new entries do not.
  }, [focusEvent?.nonce, sessionId]);
}

function useSessionStopShortcut(
  shortcuts: ReturnType<typeof useSettings>["shortcuts"],
  { stopped, stoppable, archived, onStop }: { stopped: boolean; stoppable: boolean; archived: boolean; onStop: SessionPanelProps["onStop"] },
) {
  // The stop shortcut (Ctrl+. by default; Settings → Keyboard) stops a running session or resumes a stopped one.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (isCapturing() || !triggers(event, shortcuts, "session.stop") || archived) return;
      if (stopped || stoppable) {
        event.preventDefault();
        onStop(!stopped);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [stopped, stoppable, archived, onStop, shortcuts]);
}
