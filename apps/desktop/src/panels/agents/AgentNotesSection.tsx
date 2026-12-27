// The notes on an agent's page: each with when and which turn last changed it, to edit or remove;
// a new one; Clear notes (asked first); and the notes proposed to it, to accept or dismiss.

import { useEffect, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type { AgentNote, InitiativeState, NoteProposal } from "@imperium/protocol";
import { Notice } from "@imperium/ui";

import { useReportDraft } from "../../environments/window/drafts.ts";
import { wideningCaller } from "../../daemon/userCall.ts";
import { clearNotes, decideProposal, noteChange, readNotes, readProposals, writeNote } from "../../sessions/agentNotes.ts";
import type { AgentRef } from "../../sessions/agentPage.ts";

/** The note being edited; `id` is absent for a new one. */
export type NoteDraft = { id?: string; text: string };

export interface AgentNotesViewProps {
  notes: AgentNote[];
  proposals: NoteProposal[];
  draft: NoteDraft | null;
  clearing: boolean;
  busy: boolean;
  error: string | null;
  onDraft: (draft: NoteDraft | null) => void;
  onSave: (draft: NoteDraft) => void;
  onRemove: (id: string) => void;
  onClearing: (clearing: boolean) => void;
  onClear: () => void;
  onDecide: (proposalId: string, accept: boolean) => void;
}

export function AgentNotesView(props: AgentNotesViewProps) {
  const { notes, proposals, draft, clearing, busy, error } = props;
  return (
    <>
      <section aria-label="Notes">
        <h4>Notes</h4>
        {notes.length === 0 && <p className="muted">No notes.</p>}
        <ul>
          {notes.map((note) => (
            <li key={note.id}>
              <span className="agent-note">{note.text}</span> <span className="muted">{noteChange(note)}</span>{" "}
              <button type="button" disabled={busy} onClick={() => props.onDraft({ id: note.id, text: note.text })}>
                Edit note
              </button>
              <button type="button" disabled={busy} onClick={() => props.onRemove(note.id)}>
                Remove note
              </button>
            </li>
          ))}
        </ul>
        {draft ? (
          <div>
            <textarea
              aria-label="Note"
              value={draft.text}
              onChange={(event) => props.onDraft({ ...draft, text: event.currentTarget.value })}
              onKeyDown={(event) => {
                // Ctrl+S here saves the note, not the environment around it.
                if (!(event.ctrlKey || event.metaKey) || event.key.toLowerCase() !== "s") return;
                event.preventDefault();
                event.stopPropagation();
                if (!busy && draft.text.trim()) props.onSave(draft);
              }}
            />
            <button type="button" disabled={busy || !draft.text.trim()} onClick={() => props.onSave(draft)}>
              Save note
            </button>
            <button type="button" onClick={() => props.onDraft(null)}>
              Cancel
            </button>
          </div>
        ) : (
          <button type="button" disabled={busy} onClick={() => props.onDraft({ text: "" })}>
            Add note
          </button>
        )}
        {clearing ? (
          <span role="group" aria-label="Clear notes">
            Clear every note?{" "}
            <button type="button" disabled={busy} onClick={props.onClear}>
              Clear
            </button>
            <button type="button" onClick={() => props.onClearing(false)}>
              Keep
            </button>
          </span>
        ) : (
          notes.length > 0 && (
            <button type="button" disabled={busy} onClick={() => props.onClearing(true)}>
              Clear notes
            </button>
          )
        )}
        {error && <Notice tone="danger">{error}</Notice>}
      </section>
      {proposals.length > 0 && (
        <section aria-label="Proposed notes">
          <h4>Proposed notes</h4>
          <ul>
            {proposals.map((proposal) => (
              <li key={proposal.id}>
                <span className="agent-note">{proposal.text}</span> <span className="muted">from {proposal.source}</span>{" "}
                <button type="button" disabled={busy} onClick={() => props.onDecide(proposal.id, true)}>
                  Accept
                </button>
                <button type="button" disabled={busy} onClick={() => props.onDecide(proposal.id, false)}>
                  Dismiss
                </button>
              </li>
            ))}
          </ul>
        </section>
      )}
    </>
  );
}

const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function AgentNotesSection({ client, environmentId, agentId }: { client: DaemonClient | null; environmentId: string; agentId: string }) {
  const [notes, setNotes] = useState<AgentNote[]>([]);
  const [proposals, setProposals] = useState<NoteProposal[]>([]);
  const [draft, setDraft] = useState<NoteDraft | null>(null);
  const [clearing, setClearing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** Read again after a change. */
  const [version, setVersion] = useState(0);
  const agent: AgentRef = { environment_id: environmentId, agent_id: agentId };
  useReportDraft("note", draft !== null && draft.text !== (notes.find((note) => note.id === draft.id)?.text ?? ""));

  useEffect(() => {
    if (!client) return;
    let live = true;
    const ref = { environment_id: environmentId, agent_id: agentId };
    const failed = (failure: unknown) => live && setError(`Could not load the notes: ${message(failure)}`);
    void readNotes(wideningCaller(client), ref).then((read) => live && setNotes(read.entries), failed);
    void readProposals(client, ref).then((read) => live && setProposals(read), failed);
    const stop = client.onNotification((notification) => {
      if (notification.method !== "initiative.changed") return;
      const state = notification.params as InitiativeState;
      if (live && state.environment_id === environmentId && state.agent_id === agentId) setProposals(state.note_proposals ?? []);
    });
    return () => {
      live = false;
      stop();
    };
  }, [client, environmentId, agentId, version]);

  const run = async (work: (client: DaemonClient) => Promise<unknown>) => {
    if (!client) return;
    setBusy(true);
    setError(null);
    try {
      await work(client);
      setVersion((n) => n + 1);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <AgentNotesView
      notes={notes}
      proposals={proposals}
      draft={draft}
      clearing={clearing}
      busy={busy}
      error={error}
      onDraft={setDraft}
      onSave={(next) =>
        void run(async (c) => {
          await writeNote(wideningCaller(c), agent, next.text, next.id);
          setDraft(null);
        })
      }
      onRemove={(id) => void run((c) => writeNote(wideningCaller(c), agent, "", id))}
      onClearing={setClearing}
      onClear={() =>
        void run(async (c) => {
          await clearNotes(wideningCaller(c), agent);
          setClearing(false);
        })
      }
      onDecide={(id, accept) => void run((c) => decideProposal(wideningCaller(c), agent, id, accept))}
    />
  );
}
