import { Bot, GitBranch, Play, Square } from "lucide-react";
import { DispatchPreviews } from "../pool/DispatchPreview";
import { ProjectIcon } from "../environments/projectIcons";
import { Notice, Tooltip } from "@imperium/ui";
import type { useFollowScroll } from "../sessions/useFollowScroll";
import { WaitLine } from "../components/WaitLine";
import { agentName, authoredPackages, escapeHidden, sessionTitle, type describeWait, type TranscriptItem, type TranscriptView } from "@imperium/client";
import { BudgetSendPrompts } from "./BudgetSendPrompts";
import { ModelSuggestionCard } from "./ModelSuggestionCard";
import { StatusBadge } from "./StatusBadge";
import { ToolFailureCounter } from "./ToolFailureCounter";
import { startedByNote } from "../sessions/agents";
import { branchNote } from "../sessions/branches";
import { SignerNote } from "../sessions/SignerNote";
import { EntryView, TranscriptRow } from "./SessionEntries";
import { pendingSteers } from "../sessions/queue";
import type { SessionPanelProps } from "./SessionPanel";

type SessionHeaderProps = Pick<SessionPanelProps, "session" | "icons" | "onStop" | "onResumeNow"> & {
  stoppable: boolean; stopped: boolean; stopKeys: string;
};
export function SessionHeader({ session, icons, onStop, onResumeNow, stoppable, stopped, stopKeys }: SessionHeaderProps) {
  return (
    <header className="session-top">
      <div className="session-head">
        <ProjectIcon choice={icons.iconFor(session.summary.project_dir)} />
        <h3 className="session-title">
          <Tooltip text={sessionTitle(session)} describe={false} tapToShow>
            <span tabIndex={0}>{sessionTitle(session)}</span>
          </Tooltip>
        </h3>
        <StatusBadge session={session} />
        {session.summary.model?.startsWith("imperium:") && (
          <Tooltip text="This session's conversation is sent to Imperium Cloud and the model's provider.">
            <span className="badge" tabIndex={0}>Cloud</span>
          </Tooltip>
        )}
        <ToolFailureCounter session={session} />
        {stoppable && (
          <Tooltip text={`Stop: pause the agent and its subagents at their next safe point (${stopKeys})`}>
            <button type="button" className="stop-session ghost danger" onClick={() => onStop(true)}>
              <Square aria-hidden="true" /> Stop
            </button>
          </Tooltip>
        )}
        {stopped ? (
          <Tooltip text={`Resume all work (${stopKeys})`}>
            <button type="button" className="resume-now primary" onClick={() => onStop(false)}>
              <Play aria-hidden="true" /> Resume
            </button>
          </Tooltip>
        ) : (
          session.status === "paused" && (
            <button className="resume-now primary" onClick={onResumeNow}>
              Resume now
            </button>
          )
        )}
      </div>
    </header>
  );
}

type SessionNotesProps = Pick<SessionPanelProps, "session" | "titleOf" | "onOpenSession" | "onViewComparison" | "onMerge"> & {
  archived: boolean;
};
export function SessionNotes({ session, titleOf = () => null, onOpenSession, onViewComparison, onMerge, archived }: SessionNotesProps) {
  return (
    <>
      {session.summary.isolation_notice && !archived && (
        // The default tier fell back to policy: commands run with the user's own rights.
        <Notice tone="warn" className="isolation-notice">
          {session.summary.isolation_notice}
        </Notice>
      )}

      {session.summary.branched_from && (
        <p className="branch-note muted">
          <GitBranch aria-hidden="true" />
          <span>{branchNote(session.summary, titleOf)}</span>
          {onOpenSession && (
            <button type="button" className="link" onClick={() => onOpenSession(session.summary.branched_from!.session_id)}>
              Open it
            </button>
          )}
          {session.summary.comparison_id && onViewComparison && (
            <button type="button" className="link" onClick={onViewComparison}>
              Compare side by side
            </button>
          )}
          {onMerge && !archived && session.summary.worktrees.length > 0 && (
            <Tooltip text={session.busy
              ? "Wait for the current turn to finish before merging."
              : "Apply this branch's file changes to the session it was branched from"}>
              <button
                type="button"
                className="link"
                aria-disabled={session.busy}
                onClick={() => {
                  if (!session.busy) onMerge();
                }}
              >
                Merge into source…
              </button>
            </Tooltip>
          )}
        </p>
      )}

      {session.summary.started_by && (
        <p className="branch-note muted">
          <Bot aria-hidden="true" />
          <span>{startedByNote(session.summary.started_by)}</span>
        </p>
      )}
    </>
  );
}

type SessionTranscriptProps = Pick<SessionPanelProps, "session" | "client" | "onSetModel" | "onRespond" | "onAlwaysAllow" | "onAnswer" | "onOpenAgent" | "onBranch" | "toolEffects" | "onStop" | "onResumeNow" | "budgetPrompts" | "offline"> & {
  items: TranscriptItem<SessionPanelProps["session"]["entries"][number]>[];
  level: TranscriptView;
  conversation: ReturnType<typeof useFollowScroll>["ref"];
  rendered: boolean; archived: boolean; wait: ReturnType<typeof describeWait>; stoppable: boolean;
};
export function SessionTranscript({ session, client = null, onSetModel, onRespond, onAlwaysAllow, onAnswer,
  onOpenAgent, onBranch, toolEffects, onStop, onResumeNow, budgetPrompts = [], offline, items, level, conversation,
  rendered, archived, wait, stoppable }: SessionTranscriptProps) {
  return (
    <div className="conversation" aria-live="polite" ref={conversation}>
      <AuthoredPackages entries={session.entries} />
      {items.map((item) => (
        <TranscriptRow
          key={item.index}
          item={item}
          level={level}
          draw={(entry) =>
            entry.kind === "suggestion" ? (
              <ModelSuggestionCard entry={entry} sessionId={session.summary.session_id} client={client} onSetModel={(model) => onSetModel(model).catch(() => null)} />
            ) : (
              <EntryView
                entry={entry}
                rendered={rendered}
                onRespond={onRespond}
                onAlwaysAllow={onAlwaysAllow}
                onAnswer={onAnswer}
                onOpenAgent={onOpenAgent}
                agentName={(id) => agentName(session, id)}
                onBranch={archived ? undefined : onBranch}
                capped={session.summary.capped === true}
                toolEffects={toolEffects}
              />
            )
          }
        />
      ))}
      {pendingSteers(session.queue).map((message) => (
        <EntryView
          key={`pending-steer-${message.id}`}
          pending
          entry={{
            kind: "steer",
            text: message.text,
            paused: [],
            ...(message.attachments?.length ? { attachments: message.attachments } : {}),
          }}
          rendered={rendered}
          onRespond={onRespond}
          onAnswer={onAnswer}
        />
      ))}
      {session.sent && <div className="message user prose pending">{session.sent.text}</div>}
      {wait ? (
        <WaitLine
          view={wait}
          onStop={stoppable || session.sent ? () => onStop(true) : undefined}
          onResume={() => onStop(false)}
          onResumeNow={onResumeNow}
        />
      ) : (
        session.busy && <p className="working">Working…</p>
      )}
      {!archived && <BudgetSendPrompts prompts={budgetPrompts} client={offline ? null : client} />}
      {!archived && <DispatchPreviews client={offline ? null : client} sessionId={session.summary.session_id} busy={session.busy} />}
    </div>
  );
}

type SessionNoticesProps = Pick<SessionPanelProps, "session" | "onUnarchive" | "onStop"> & {
  archived: boolean; stopped: boolean;
};
export function SessionNotices({ session, onUnarchive, onStop, archived, stopped }: SessionNoticesProps) {
  return (
    <>
      {archived && (
        <div className="archived-note" role="status">
          <span>
            {session.summary.imported_from?.signer ? (
              <SignerNote signer={session.summary.imported_from.signer} />
            ) : session.summary.imported_from
              ? "Imported, unsigned: who made this session cannot be checked. It is read-only."
              : "This session is archived: it is not running and keeps its history. Unarchive it to continue."}
          </span>
          {onUnarchive && !session.summary.imported_from && (
            <button className="primary" onClick={onUnarchive}>
              Unarchive
            </button>
          )}
        </div>
      )}

      {session.summary.model === null && !archived && (
        <p className="needs-model" role="status">
          This session has no model yet. Pick one with the model selector under the message box (or set a default under
          Settings → Models);
          {session.status === "needs_model"
            ? " your messages are waiting and run as soon as it has one."
            : " messages you send wait until then."}
        </p>
      )}

      {stopped && !archived && (
        <div className="stopped-banner" role="status">
          <span>Stopped. The agent and its subagents are paused where they were; messages you send wait in the queue.</span>
          <button className="primary" onClick={() => onStop(false)}>
            <Play aria-hidden="true" /> Resume
          </button>
        </div>
      )}
    </>
  );
}

/** The harness packages this session's model wrote; nothing when it wrote none. */
function AuthoredPackages({ entries }: { entries: readonly { kind: string }[] }) {
  const packages = authoredPackages(entries);
  if (packages.length === 0) return null;
  return (
    <p className="muted">
      Authored harnesses: {packages.map((item) => `${escapeHidden(item.name)} v${item.version}`).join(", ")}
    </p>
  );
}
