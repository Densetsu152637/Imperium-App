// One persistent agent's page, in the environment window's Agents section: status, Pause or Resume,
// Restart, a fresh conversation, what Pause stopped and the activity record. PERSIST-26B adds notes,
// proposals and the context list below.

import { useCallback, useContext, useEffect, useRef, useState, type ReactNode } from "react";
import type { DaemonClient, SessionState } from "@imperium/client";
import type { AgentActivityEntry, EnvironmentAgent, PersistentAgentStatus } from "@imperium/protocol";
import { Notice, useConfirm } from "@imperium/ui";

import { wideningCaller } from "../../daemon/userCall.ts";
import { discardThen, DraftContext } from "../../environments/window/drafts.ts";
import {
  FRESH_EXPLANATION,
  activityLink,
  agentActivity,
  freshConversation,
  pauseAgent,
  restartAgent,
  resumeAgent,
  statusOfNotification,
} from "../../sessions/agentPage.ts";
import { AgentContextList } from "./AgentContextList.tsx";
import { AgentNotesSection } from "./AgentNotesSection.tsx";
import { AgentSchedules } from "./AgentSchedules.tsx";
import { AgentStatusDisplay } from "./AgentStatusDisplay.tsx";
import { UnattendedSection } from "./UnattendedSection.tsx";

export interface AgentPageViewProps {
  agent: EnvironmentAgent;
  status: PersistentAgentStatus | undefined;
  busy: boolean;
  disabled?: boolean;
  error: string | null;
  /** What the last Pause stopped; null before one. */
  stopped: string[] | null;
  activity: AgentActivityEntry[];
  /** The fresh-conversation question, while it is asked. */
  fresh: { clearNotes: boolean } | null;
  onBack: () => void;
  onEdit: () => void;
  onOpenSession?: (sessionId: string) => void;
  onPause: () => void;
  onResume: () => void;
  onRestart: () => void;
  onFresh: (question: { clearNotes: boolean } | null) => void;
  onStartFresh: (clearNotes: boolean) => void;
  /** The notes and context sections. */
  children?: ReactNode;
}

export function AgentPageView(props: AgentPageViewProps) {
  const { agent, status, busy, disabled, error, stopped, activity, fresh, onOpenSession } = props;
  const off = busy || disabled;
  const sessionId = agent.session_id;
  return (
    <div className="agent-page">
      <header className="agent-page-header">
        <button type="button" onClick={props.onBack}>
          Back to agents
        </button>
        <h3>{agent.name}</h3>
        <AgentStatusDisplay status={status} />
      </header>
      <div className="agent-page-actions">
        <button type="button" disabled={!sessionId || !onOpenSession} onClick={() => sessionId && onOpenSession?.(sessionId)}>
          Open chat
        </button>
        {status?.state === "paused" ? (
          <button type="button" disabled={off} onClick={props.onResume}>
            Resume
          </button>
        ) : (
          <button type="button" disabled={off} onClick={props.onPause}>
            Pause
          </button>
        )}
        <button type="button" disabled={off} onClick={props.onRestart}>
          Restart
        </button>
        <button type="button" disabled={off} onClick={() => props.onFresh({ clearNotes: false })}>
          Fresh conversation
        </button>
        <button type="button" disabled={off} onClick={props.onEdit}>
          Agent settings
        </button>
      </div>
      {fresh && (
        <div role="group" aria-label="Fresh conversation">
          <p>{FRESH_EXPLANATION}</p>
          <label>
            <input type="checkbox" checked={fresh.clearNotes} onChange={(event) => props.onFresh({ clearNotes: event.currentTarget.checked })} />
            Also clear the notes
          </label>
          <button type="button" disabled={off} onClick={() => props.onStartFresh(fresh.clearNotes)}>
            Start fresh conversation
          </button>
          <button type="button" onClick={() => props.onFresh(null)}>
            Cancel
          </button>
        </div>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {stopped && (
        <section aria-label="Stopped by Pause">
          <h4>Stopped by Pause</h4>
          {stopped.length === 0 ? (
            <p className="muted">Nothing was running.</p>
          ) : (
            <ul>
              {stopped.map((line, index) => (
                <li key={index}>{line}</li>
              ))}
            </ul>
          )}
        </section>
      )}
      <section aria-label="Activity">
        <h4>Activity</h4>
        {activity.length === 0 ? (
          <p className="muted">No activity yet.</p>
        ) : (
          <ul>
            {activity.map((entry, index) => {
              const link = activityLink(entry);
              return (
                <li key={index}>
                  <time>{new Date(entry.at_ms).toLocaleString()}</time> <span>{entry.text}</span>{" "}
                  {link && onOpenSession && (
                    <button type="button" onClick={() => onOpenSession(link.sessionId)}>
                      {link.label}
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </section>
      {props.children}
    </div>
  );
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

type Props = Pick<AgentPageViewProps, "agent" | "status" | "disabled" | "onBack" | "onEdit" | "onOpenSession"> & {
  client: DaemonClient | null;
  environmentId: string;
  /** The agent's session as the window holds it, for its context list. */
  session?: SessionState;
};

/** The page with its daemon calls; give it a `key` of the agent's id. */
export function AgentPage({ client, environmentId, session, ...rest }: Props) {
  const agentId = rest.agent.id;
  // The note and schedule drafts below are lost when the page unmounts, so leaving it asks. They
  // are still passed on to the window, which asks before it closes.
  const reportUp = useContext(DraftContext);
  const drafts = useRef(new Set<string>());
  const reportDraft = useCallback(
    (key: string, dirty: boolean) => {
      if (dirty) drafts.current.add(key);
      else drafts.current.delete(key);
      reportUp(key, dirty);
    },
    [reportUp],
  );
  const [confirmDialog, confirm] = useConfirm();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [stopped, setStopped] = useState<string[] | null>(null);
  const [activity, setActivity] = useState<AgentActivityEntry[]>([]);
  const [fresh, setFresh] = useState<{ clearNotes: boolean } | null>(null);
  const [notesKey, setNotesKey] = useState(0);
  const ref = { environment_id: environmentId, agent_id: agentId };

  useEffect(() => {
    if (!client) return;
    let live = true;
    const load = () =>
      void agentActivity(wideningCaller(client), { environment_id: environmentId, agent_id: agentId }).then(
        (entries) => live && setActivity(entries),
        (failure) => live && setError(`Could not load the activity: ${message(failure)}`),
      );
    load();
    const stop = client.onNotification((notification) => {
      if (statusOfNotification(notification, environmentId)?.agentId === agentId) load();
    });
    return () => {
      live = false;
      stop();
    };
  }, [client, environmentId, agentId]);

  const run = async (work: (client: DaemonClient) => Promise<unknown>) => {
    if (!client) return;
    setBusy(true);
    setError(null);
    try {
      await work(client);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <DraftContext.Provider value={reportDraft}>
    {confirmDialog}
    <AgentPageView
      {...rest}
      onBack={() => discardThen(drafts.current.size > 0, confirm, rest.onBack)}
      onEdit={() => discardThen(drafts.current.size > 0, confirm, rest.onEdit)}
      busy={busy}
      error={error}
      stopped={stopped}
      activity={activity}
      fresh={fresh}
      onPause={() => void run(async (c) => setStopped(await pauseAgent(wideningCaller(c), ref)))}
      onResume={() =>
        void run(async (c) => {
          await resumeAgent(wideningCaller(c), ref);
          setStopped(null);
        })
      }
      onRestart={() => void run((c) => restartAgent(wideningCaller(c), ref))}
      onFresh={setFresh}
      onStartFresh={(clearNotes) =>
        void run(async (c) => {
          await freshConversation(wideningCaller(c), ref, clearNotes);
          setFresh(null);
          // The notes section reads again when it remounts.
          if (clearNotes) setNotesKey((key) => key + 1);
        })
      }
    >
      <AgentNotesSection key={notesKey} client={client} environmentId={environmentId} agentId={agentId} />
      <AgentContextList session={session} />
      <AgentSchedules client={client} environmentId={environmentId} agent={rest.agent} disabled={rest.disabled} />
      <UnattendedSection client={client} disabled={rest.disabled} environmentId={environmentId} agentId={agentId} />
    </AgentPageView>
    </DraftContext.Provider>
  );
}
