// The session's requests above the composer: one quiet line, closed until asked, that counts what
// is done. Open, it lists each request in the user's words with its state; the user marks one done,
// reopens it, changes its words, drops it or adds one. The count follows the agent through the
// daemon's `session.requests_changed`.

import { Check, ChevronDown, ChevronRight, Pencil, RotateCcw, Trash } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import type { DaemonClient } from "@imperium/client";
import type { SessionRequest, SessionRequestListResult, SessionSummary } from "@imperium/protocol";
import { IconButton } from "../components/IconButton";
import {
  changeRequest,
  focusAfterDrop,
  requestAnnouncement,
  requestState,
  requestSummary,
  shownRequests,
  type RequestChange,
} from "../sessions/requests";
import "./requestList.css";

/** The session's requests, read again when `revision` changes; nothing on a daemon without them. */
function useRequests(sessionId: string, client: DaemonClient, revision: string) {
  const [items, setItems] = useState<SessionRequest[]>([]);
  useEffect(() => {
    let live = true;
    client
      .call<SessionRequestListResult>("session.requests", { session_id: sessionId })
      .then((result) => live && setItems(result.items))
      .catch(() => undefined);
    return () => {
      live = false;
    };
  }, [client, sessionId, revision]);
  useEffect(
    () =>
      client.onNotification((notification) => {
        if (notification.method !== "session.requests_changed") return;
        const changed = notification.params as SessionRequestListResult;
        if (changed.session_id === sessionId) setItems(changed.items);
      }),
    [client, sessionId],
  );
  return { items, setItems };
}

export function RequestList({ summary: session, client, revision }: { summary: SessionSummary; client: DaemonClient; revision: string }) {
  const sessionId = session.session_id;
  const { items, setItems } = useRequests(sessionId, client, revision);
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<{ id: string; words: string } | null>(null);
  const [adding, setAdding] = useState("");
  const [said, setSaid] = useState("");
  const [failed, setFailed] = useState<string | null>(null);
  const listId = useId();
  const root = useRef<HTMLElement>(null);
  /** Where focus goes once the list shows the change: a request's id, or the line itself. */
  const focusNext = useRef<string | null>(null);
  useEffect(() => {
    const id = focusNext.current;
    if (id === null) return;
    focusNext.current = null;
    const row = root.current?.querySelector(`[data-request="${id}"]`);
    (row ?? root.current)?.querySelector<HTMLButtonElement>("button")?.focus();
  }, [items, editing]);

  const summary = requestSummary(items);
  if (summary === null) return null;

  const send = (change: RequestChange) => {
    const announced = requestAnnouncement(change, items);
    changeRequest(session, client, sessionId, change)
      .then((result) => {
        setItems(result.items);
        setSaid(announced);
        setFailed(null);
      })
      .catch((error: unknown) => {
        focusNext.current = null;
        setFailed(`Could not change the request: ${error instanceof Error ? error.message : String(error)}`);
      });
  };
  const drop = (id: string) => {
    focusNext.current = focusAfterDrop(items, id) ?? "";
    send({ action: "drop", id });
  };
  const save = () => {
    const words = editing?.words.trim();
    if (editing && words) send({ action: "edit", id: editing.id, words });
    setEditing(null);
  };
  const add = (event: FormEvent) => {
    event.preventDefault();
    const words = adding.trim();
    if (!words) return;
    send({ action: "add", words });
    setAdding("");
  };
  const Chevron = open ? ChevronDown : ChevronRight;

  return (
    <section className="requests" aria-label="Requests" ref={root}>
      <button type="button" className="requests-line" aria-expanded={open} aria-controls={listId} onClick={() => setOpen(!open)}>
        <Chevron aria-hidden="true" />
        {summary}
      </button>
      {open && (
        <div id={listId}>
          <ol>
            {shownRequests(items).map((item) => (
              <li key={item.id} data-request={item.id} className={item.state}>
                {editing?.id === item.id ? (
                  <input
                    className="field"
                    aria-label="Change the words of the request"
                    autoFocus
                    value={editing.words}
                    onChange={(event) => setEditing({ id: item.id, words: event.target.value })}
                    onKeyDown={(event) => {
                      if (event.key === "Enter") {
                        // Focus moves to the row's first button, which this key press would else press.
                        event.preventDefault();
                        focusNext.current = item.id;
                        save();
                      }
                      if (event.key === "Escape") {
                        event.stopPropagation();
                        focusNext.current = item.id;
                        setEditing(null);
                      }
                    }}
                    onBlur={save}
                  />
                ) : (
                  <span className="requests-words">
                    {item.words}
                    <span className="requests-state muted">{requestState(item)}</span>
                  </span>
                )}
                <span className="buttons">
                  {item.state === "done" ? (
                    <IconButton icon={RotateCcw} label="Reopen request" size="sm" onClick={() => send({ action: "reopen", id: item.id })} />
                  ) : (
                    <IconButton icon={Check} label="Mark request done" size="sm" onClick={() => send({ action: "done", id: item.id })} />
                  )}
                  <IconButton icon={Pencil} label="Change the request's words" size="sm" onClick={() => setEditing({ id: item.id, words: item.words })} />
                  <IconButton icon={Trash} label="Drop request" size="sm" onClick={() => drop(item.id)} />
                </span>
              </li>
            ))}
          </ol>
          <form onSubmit={add}>
            <input className="field" aria-label="Add a request" placeholder="Add a request" value={adding} onChange={(event) => setAdding(event.target.value)} />
          </form>
        </div>
      )}
      {failed && (
        <p className="notice" role="alert">
          {failed}
        </p>
      )}
      <p className="visually-hidden" role="status">
        {said}
      </p>
    </section>
  );
}
