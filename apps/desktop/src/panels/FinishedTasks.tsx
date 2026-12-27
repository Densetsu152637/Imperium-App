// The task scopes of a session (`harness.task_scope`): what each was, a Pin button, and a Recall
// button that shows the stored text to the user and adds nothing to the agent's conversation.
// Titles and stored text are untrusted: they are drawn as plain text, never as markdown or links.
// With nothing to show (task scopes off, or a daemon that refuses the call) it draws nothing.

import { useCallback, useEffect, useState } from "react";
import type { ScopeEntry, ScopeListResult, ScopeReadResult } from "@imperium/protocol";
import { formatCount } from "@imperium/client";
import { callGated, type Caller } from "../daemon/userCall.ts";

/** What has been read of one scope. */
export type Recalled = ScopeReadResult & { id: string };

const STATE: Record<ScopeEntry["state"], string> = { open: "Open", closed: "Closed", ejected: "Set aside" };

export function FinishedTasksView({
  list,
  recalled,
  onRecall,
  onMore,
  onClose,
  onPin,
}: {
  list: ScopeListResult;
  recalled: Recalled | null;
  onRecall: (id: string) => void;
  onMore: () => void;
  onClose: () => void;
  onPin: (id: string, pinned: boolean) => void;
}) {
  if (list.scopes.length === 0) return null;
  return (
    <details className="finished-tasks">
      <summary>Tasks ({list.scopes.length})</summary>
      <ul aria-label="Tasks of this session">
        {list.scopes.map((scope) => {
          const pinned = list.pins.includes(scope.id);
          const name = scope.title || `scope ${scope.id}`;
          return (
            <li key={scope.id}>
              <span>{name}</span>
              <span className="muted">
                {" "}
                {STATE[scope.state]}
                {scope.tokens > 0 ? `, ${formatCount(scope.tokens)} tokens` : ""}
              </span>
              {scope.state === "ejected" && (
                <button type="button" aria-label={`Recall ${name}`} onClick={() => onRecall(scope.id)}>
                  Recall
                </button>
              )}
              <button
                type="button"
                aria-pressed={pinned}
                aria-label={`Pin ${name}`}
                onClick={() => onPin(scope.id, !pinned)}
              >
                {pinned ? "Unpin" : "Pin"}
              </button>
              {recalled?.id === scope.id && (
                <section aria-label={`Stored text of ${name}`}>
                  <p className="muted">
                    Shown to you only; the agent does not receive it.
                    {recalled.untrusted ? " Untrusted text." : ""}
                    {recalled.local_only ? " For this computer only." : ""}
                  </p>
                  {recalled.missing && <p role="status">{recalled.missing}</p>}
                  {recalled.parts.map((part, index) => (
                    <pre key={index}>{part}</pre>
                  ))}
                  {recalled.truncated && (
                    <button type="button" onClick={onMore}>
                      Show more
                    </button>
                  )}
                  <button type="button" onClick={onClose}>
                    Close
                  </button>
                </section>
              )}
            </li>
          );
        })}
      </ul>
    </details>
  );
}

const EMPTY: ScopeListResult = { scopes: [], pins: [] };

/** The list of `sessionId`, read again whenever `revision` changes. */
export function FinishedTasks({ sessionId, revision, client }: { sessionId: string; revision: string; client: Caller | null }) {
  const [list, setList] = useState<ScopeListResult>(EMPTY);
  const [recalled, setRecalled] = useState<Recalled | null>(null);

  const refresh = useCallback(() => {
    if (!client) return Promise.resolve();
    return callGated<ScopeListResult>(client, "scope.list", { session_id: sessionId })
      .then(setList)
      .catch(() => setList(EMPTY));
  }, [client, sessionId]);

  useEffect(() => {
    setRecalled(null);
    setList(EMPTY);
  }, [sessionId]);
  useEffect(() => {
    void refresh();
  }, [refresh, revision]);

  const read = (id: string, before: string[]) => {
    if (!client) return;
    // The daemon counts characters, which are code points, not UTF-16 units.
    const offset = before.reduce((sum, part) => sum + [...part].length, 0);
    void callGated<ScopeReadResult>(client, "scope.read", { session_id: sessionId, scope: id, offset })
      .then((page) => setRecalled({ ...page, id, parts: [...before, ...page.parts] }))
      .catch((error: unknown) =>
        setRecalled({ id, parts: before, truncated: false, untrusted: true, local_only: true, missing: String(error) }),
      );
  };

  return (
    <FinishedTasksView
      list={list}
      recalled={recalled}
      onRecall={(id) => read(id, [])}
      onMore={() => recalled && read(recalled.id, recalled.parts)}
      onClose={() => setRecalled(null)}
      onPin={(id, pinned) => {
        if (!client) return;
        void callGated(client, pinned ? "scope.pin" : "scope.unpin", { session_id: sessionId, scope: Number(id) })
          .then(refresh)
          .catch(() => {});
      }}
    />
  );
}
