// An agent's notes, the notes proposed to it, and what its context holds, without React.

import type { AgentNote, AgentNotes, InitiativeState, NoteProposal } from "@imperium/protocol";
import type { ContextBreakdown, Entry } from "@imperium/client";

import type { AgentRef } from "./agentPage.ts";

type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

export const readNotes = (caller: Caller, agent: AgentRef) => caller.call<AgentNotes>("environments.agent_notes", agent);

/** Adds a note (no `entry_id`), changes one, or removes it (empty text). */
export const writeNote = (caller: Caller, agent: AgentRef, text: string, entry_id?: string) =>
  caller.call<AgentNotes>("environments.agent_note_write", { ...agent, entry_id, text });

export const clearNotes = (caller: Caller, agent: AgentRef) => caller.call("environments.agent_notes_clear", agent);

export const readProposals = (caller: Caller, agent: AgentRef): Promise<NoteProposal[]> =>
  caller.call<InitiativeState>("initiative.get", agent).then((state) => state.note_proposals ?? []);

export const decideProposal = (caller: Caller, agent: AgentRef, proposal_id: string, accept: boolean) =>
  caller.call("environments.agent_note_decide", { ...agent, proposal_id, accept });

/** When a note was last changed, and by which turn (none for the user's own edit). */
export const noteChange = (note: AgentNote): string =>
  `${new Date(note.written_at).toLocaleString()}, ${note.turn ? `by turn ${note.turn}` : "by you"}`;

/** The names of the skills the conversation loaded, from its successful `load_skill` calls. */
export function loadedSkills(entries: Entry[]): string[] {
  const names = new Set<string>();
  for (const entry of entries) {
    if (entry.kind !== "tool" || entry.ok !== true) continue;
    try {
      let args = JSON.parse(entry.arguments) as { name?: unknown; arguments?: { name?: unknown } };
      let tool = entry.tool;
      // Called through the tool proxy: the real call is nested in the arguments.
      if (args.name === "load_skill" && args.arguments) {
        tool = "load_skill";
        args = args.arguments;
      }
      if (tool === "load_skill" && typeof args.name === "string") names.add(args.name);
    } catch {
      // History recorded without arguments names no skill.
    }
  }
  return [...names];
}

/** The latest breakdown's categories that hold something. */
export const contextCategories = (breakdown: ContextBreakdown | undefined) => (breakdown?.categories ?? []).filter((category) => category.tokens !== 0);
