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
}: {
  sessions: SessionSummary[] | null;
  /** Whether the last listing failed. */
  failed: boolean;
  client: DaemonClient | null;
  /** Whether this phone was paired to drive agents. */
  interact?: boolean;
  onRefresh: () => void;
}) {
  const [opened, setOpened] = useState<string | null>(null);
  const shown = sessions?.find(({ session_id }) => session_id === opened);
  if (shown) return <SessionView key={shown.session_id} summary={shown} client={client} interact={interact} onBack={() => setOpened(null)} />;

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
          const { label, tone } = sessionStatus(session.status);
          return (
            <li key={session.session_id}>
              <button type="button" className="card row" onClick={() => setOpened(session.session_id)}>
                <span className="row-title">{sessionName(session)}</span>
                <Badge tone={tone} focusable={false}>
                  {label}
                </Badge>
                <span className="row-detail">{[session.model, session.status_detail].filter(Boolean).join(" · ") || session.project_dir}</span>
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
