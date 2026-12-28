import type { DaemonClient } from "@imperium/client";
import type { SessionSummary } from "@imperium/protocol";
import { Badge, EmptyState, LoadingState } from "@imperium/ui";
import { MessagesSquare } from "lucide-react";
import { useState } from "react";

import { NewSession } from "./Drive.tsx";
import { SessionView } from "./SessionView.tsx";
import { sessionName, sessionStatus } from "./status.ts";

export function Sessions({
  sessions,
  failed,
  client,
  interact = false,
  onRefresh,
  elsewhere,
}: {
  sessions: SessionSummary[] | null;
  /** Whether the last listing failed. */
  failed: boolean;
  client: DaemonClient | null;
  /** Whether this phone was paired to drive agents. */
  interact?: boolean;
  onRefresh: () => void;
  /** For a session handed away: how the paired computer that runs it shows it. */
  elsewhere?: (session: SessionSummary) => { session: SessionSummary; client: DaemonClient | null; interact: boolean } | null;
}) {
  const [opened, setOpened] = useState<string | null>(null);
  const shown = sessions?.find(({ session_id }) => session_id === opened);
  if (shown) {
    const there = elsewhere?.(shown);
    return (
      <SessionView
        key={shown.session_id}
        summary={there?.session ?? shown}
        client={there ? there.client : client}
        interact={there ? there.interact : interact}
        onBack={() => setOpened(null)}
      />
    );
  }

  const refresh = (
    <button type="button" className="small" onClick={onRefresh}>
      Refresh
    </button>
  );
  // Without a connection, or after a failure, nothing is loading: a notice above the view says why.
  if (sessions === null) return client && !failed ? <LoadingState label="Loading sessions…" /> : null;
  const active = sessions.filter(({ archived }) => !archived);
  if (active.length === 0) return <EmptyState icon={MessagesSquare} title="No sessions" body="Sessions running on this computer appear here." action={refresh} />;
  return (
    <>
      <ul className="list" aria-label="Sessions">
        {active.map((session) => {
          // One entry for the lineage: the running side's status under this computer's row.
          const { label, tone } = sessionStatus(elsewhere?.(session)?.session.status ?? session.status);
          return (
            <li key={session.session_id}>
              <button type="button" className="card row" onClick={() => setOpened(session.session_id)}>
                <span className="row-title">{sessionName(session)}</span>
                <Badge tone={tone} focusable={false}>
                  {label}
                </Badge>
                <span className="row-detail">{session.away ? `Runs on ${session.away.computer}` : [session.model, session.status_detail].filter(Boolean).join(" · ") || session.project_dir}</span>
              </button>
            </li>
          );
        })}
      </ul>
      {interact && client && (
        <NewSession
          sessions={sessions}
          client={client}
          onCreated={(id) => {
            setOpened(id);
            onRefresh();
          }}
        />
      )}
      <div className="actions">{refresh}</div>
    </>
  );
}
