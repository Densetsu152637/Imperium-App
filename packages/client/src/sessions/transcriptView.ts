// How much of the work a session shows: four levels over the same entries. Pure, so the rules are
// tested without a window (test/transcriptView.test.ts); the desktop and the phone draw the items.
//
// - summary: per turn the user's messages, one line for the work, and the final reply;
// - normal: the conversation in full, each run of tool calls folded into one line, no thinking;
// - thinking: normal with the model's thinking;
// - verbose: every entry on its own (the views open each call's input and output).
//
// At every level the user's messages, the agent's (final) text, approvals, questions, plan reviews,
// errors and notices stay, and a line that folds calls says how many failed.

import type { Entry, ToolEntry } from "./sessions.ts";
import { PROGRAM_TOOL, formatToolDuration, groupToolRuns, type ToolRunItem } from "./toolCalls.ts";

export type TranscriptView = "summary" | "normal" | "thinking" | "verbose";

/** The levels in the order the shortcut steps through them, each with what it shows. */
export const TRANSCRIPT_VIEWS: readonly { value: TranscriptView; label: string; description: string }[] = [
  { value: "summary", label: "Summary", description: "Your messages, one line for the work and the final reply." },
  { value: "normal", label: "Normal", description: "The whole conversation, with tool calls folded into one line." },
  { value: "thinking", label: "Thinking", description: "Normal, plus the model's thinking." },
  { value: "verbose", label: "Verbose", description: "Every call on its own, with its input and output open." },
];

export const isTranscriptView = (value: unknown): value is TranscriptView => TRANSCRIPT_VIEWS.some((view) => view.value === value);

export const transcriptViewLabel = (view: TranscriptView): string => TRANSCRIPT_VIEWS.find((each) => each.value === view)!.label;

export function nextTranscriptView(view: TranscriptView): TranscriptView {
  const at = TRANSCRIPT_VIEWS.findIndex((each) => each.value === view);
  return TRANSCRIPT_VIEWS[(at + 1) % TRANSCRIPT_VIEWS.length]!.value;
}

/** What one turn's work line says. A number that cannot be known is null, never a guess. */
export type WorkSummary = {
  running: boolean;
  /** The sum of the durations of the turn's thoughts and calls; null when none is known. */
  durationMs: number | null;
  calls: number;
  failed: number;
  files: number | null;
  added: number | null;
  removed: number | null;
  /** While the turn runs: its newest text (else the running call), as one line. */
  newest: string | null;
};

/** One thing a transcript draws. `index` is where its first entry sits in the source list, unique
 * among the items of one list; `inner` lists every entry it holds. */
export type TranscriptItem<E> =
  | { kind: "entry"; entry: E; index: number }
  | { kind: "tools"; calls: ToolEntry[]; index: number; inner: number[] }
  | { kind: "program"; program: ToolEntry; calls: ToolEntry[]; index: number; inner: number[] }
  | { kind: "work"; work: WorkSummary; items: TranscriptItem<E>[]; index: number; inner: number[] };

export type TranscriptOptions = {
  /** Whether the last turn still runs; taken as running when it has no end entry and this is absent. */
  running?: boolean;
};

export function transcriptItems<E extends Entry>(
  entries: readonly E[],
  view: TranscriptView,
  options: TranscriptOptions = {},
): TranscriptItem<E>[] {
  const all = entries.map((_, index) => index);
  if (view === "summary") return summaryItems(entries, options.running);
  if (view === "normal") return grouped(entries, all.filter((index) => entries[index]!.kind !== "thinking"));
  const items = grouped(entries, all);
  if (view === "thinking") return items;
  return items.flatMap((item): TranscriptItem<E>[] =>
    item.kind === "tools" ? item.inner.map((index) => ({ kind: "entry", entry: entries[index]!, index })) : [item],
  );
}

/** `groupToolRuns` over the entries at `shown`, with positions in the whole list. */
function grouped<E extends Entry>(entries: readonly E[], shown: readonly number[]): TranscriptItem<E>[] {
  const list = shown.map((index) => entries[index]!);
  return groupToolRuns(list).map((item: ToolRunItem<E>): TranscriptItem<E> => {
    const index = shown[item.index]!;
    if (item.kind === "entry") return { kind: "entry", entry: item.entry, index };
    if (item.kind === "program") {
      return { kind: "program", program: item.program, calls: item.calls, index, inner: [index, ...item.inner.map((at) => shown[at]!)] };
    }
    return { kind: "tools", calls: item.calls, index, inner: item.calls.map((_, at) => shown[item.index + at]!) };
  });
}

/** The item that holds source entry `entryIndex`; an entry hidden at this level lands on the item
 * before it. Null when there is no such item. */
export function transcriptItemForEntry(items: readonly TranscriptItem<unknown>[], entryIndex: number, entryCount: number): number | null {
  if (entryIndex < 0 || entryIndex >= entryCount || items.length === 0) return null;
  const holding = items.findIndex((item) => (item.kind === "entry" ? item.index === entryIndex : item.inner.includes(entryIndex)));
  if (holding >= 0) return holding;
  for (let i = items.length - 1; i >= 0; i--) if (items[i]!.index <= entryIndex) return i;
  return 0;
}

const endsTurn = (entry: Entry): boolean => entry.kind === "turn" || entry.kind === "error" || (entry.kind === "notice" && entry.stopped === true);

/** The turns: each starts at a user message or after the end of the one before. */
function turnsOf(entries: readonly Entry[]): number[][] {
  const turns: number[][] = [];
  let turn: number[] = [];
  const close = () => {
    if (turn.length) turns.push(turn);
    turn = [];
  };
  entries.forEach((entry, index) => {
    if (entry.kind === "user") close();
    turn.push(index);
    if (endsTurn(entry)) close();
  });
  close();
  return turns;
}

function summaryItems<E extends Entry>(entries: readonly E[], running: boolean | undefined): TranscriptItem<E>[] {
  const items: TranscriptItem<E>[] = [];
  const turns = turnsOf(entries);
  turns.forEach((turn, at) => {
    const live = at === turns.length - 1 && !endsTurn(entries[turn[turn.length - 1]!]!) && (running ?? true);
    const texts = turn.filter((index) => entries[index]!.kind === "assistant");
    // While calls still come, any text may turn out not to be the final reply.
    const final = live && turn.some((index) => entries[index]!.kind === "tool") ? undefined : texts[texts.length - 1];
    const hidden = turn.filter((index) => {
      const kind = entries[index]!.kind;
      return kind === "thinking" || kind === "tool" || kind === "task" || kind === "turn" || (kind === "assistant" && index !== final);
    });
    const work = hidden.filter((index) => entries[index]!.kind !== "turn");
    for (const index of turn) {
      if (index === work[0]) {
        items.push({
          kind: "work",
          work: summarizeWork(work.map((each) => entries[each]!), live),
          items: grouped(entries, work).flatMap((item): TranscriptItem<E>[] =>
            item.kind === "tools" ? item.inner.map((each) => ({ kind: "entry", entry: entries[each]!, index: each })) : [item],
          ),
          index,
          inner: work,
        });
      }
      if (!hidden.includes(index)) items.push({ kind: "entry", entry: entries[index]!, index });
    }
  });
  return items;
}

const lastLine = (text: string): string | null => text.trim().split("\n").pop()?.trim() || null;

/** The numbers of one turn's work line, from the entries it folds away. */
export function summarizeWork(entries: readonly Entry[], running: boolean): WorkSummary {
  const calls = entries.filter((entry): entry is ToolEntry => entry.kind === "tool");
  const programs = new Set(calls.filter((call) => call.tool === PROGRAM_TOOL).map((call) => call.callId));
  let durationMs: number | null = null;
  for (const entry of entries) {
    // A program's own time already holds the calls it made.
    if (entry.kind === "tool" && entry.parentCallId && programs.has(entry.parentCallId)) continue;
    if ((entry.kind === "tool" || entry.kind === "thinking") && entry.durationMs !== null) durationMs = (durationMs ?? 0) + entry.durationMs;
  }
  let newest: string | null = null;
  if (running) {
    const text = entries.findLast((entry) => entry.kind === "assistant");
    const current = calls.findLast((call) => call.ok === null);
    newest = (text?.kind === "assistant" ? lastLine(text.text) : null) ?? (current ? current.summary || current.tool : null);
  }
  return {
    running,
    durationMs,
    calls: calls.length,
    failed: calls.filter((call) => call.ok === false).length,
    ...changes(calls),
    newest,
  };
}

type Changes = Pick<WorkSummary, "files" | "added" | "removed">;

/** Files and lines from the successful `edit_file` and `write_file` calls. A `write_file` result
 * does not say what was added and removed, so it counts toward files only, and the line numbers of
 * the whole turn are then left out: a part of the sum would read as the total. */
function changes(calls: readonly ToolEntry[]): Changes {
  const paths = new Set<string>();
  let pathsKnown = true;
  let linesKnown = true;
  let added = 0;
  let removed = 0;
  let any = false;
  for (const call of calls) {
    if (call.ok !== true || (call.tool !== "edit_file" && call.tool !== "write_file")) continue;
    any = true;
    const args = parseArguments(call.arguments);
    const path = typeof args?.path === "string" ? args.path : cutPath(call.arguments);
    if (path === null) pathsKnown = false;
    else paths.add(path);
    const lines = call.tool === "edit_file" && args ? editedLines(args, call.output) : null;
    if (lines) {
      added += lines.added;
      removed += lines.removed;
    } else linesKnown = false;
  }
  if (!any) return { files: null, added: null, removed: null };
  return { files: pathsKnown ? paths.size : null, added: linesKnown ? added : null, removed: linesKnown ? removed : null };
}

function parseArguments(raw: string): Record<string, unknown> | null {
  try {
    const value: unknown = JSON.parse(raw);
    return value && typeof value === "object" ? (value as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** The path in arguments cut short for display, when its whole string is still there. */
function cutPath(raw: string): string | null {
  const found = /"path"\s*:\s*("(?:[^"\\]|\\.)*")/.exec(raw);
  if (!found) return null;
  try {
    return JSON.parse(found[1]!) as string;
  } catch {
    return null;
  }
}

function linesOf(text: string): string[] {
  if (!text) return [];
  const lines = text.split("\n");
  if (text.endsWith("\n")) lines.pop();
  return lines;
}

/** What one edit added and removed: the lines of its old and new text that are not shared at the
 * start or the end, times the places it replaced. */
function editedLines(args: Record<string, unknown>, output: string): { added: number; removed: number } | null {
  const { old_string: before, new_string: after } = args;
  if (typeof before !== "string" || typeof after !== "string") return null;
  let places = 1;
  if (args.replace_all === true) {
    const found = /\((\d+) replacements\)/.exec(output.split("\n", 1)[0]!);
    if (!found) return null;
    places = Number(found[1]);
  }
  const old = linesOf(before);
  const next = linesOf(after);
  let start = 0;
  while (start < old.length && start < next.length && old[start] === next[start]) start++;
  let end = 0;
  while (end < old.length - start && end < next.length - start && old[old.length - 1 - end] === next[next.length - 1 - end]) end++;
  return { added: (next.length - start - end) * places, removed: (old.length - start - end) * places };
}

/** `Worked for 12.0 s, 14 calls, 2 files changed (+10 −3)`; what is unknown is left out. */
export function describeWork(work: WorkSummary): string {
  const parts = [work.durationMs === null ? "Worked" : `Worked for ${formatToolDuration(work.durationMs)}`];
  if (work.calls > 0) parts.push(`${work.calls} ${work.calls === 1 ? "call" : "calls"}`);
  const size = work.added === null || work.removed === null ? "" : ` (+${work.added} −${work.removed})`;
  if (work.files !== null) parts.push(`${work.files} ${work.files === 1 ? "file" : "files"} changed${size}`);
  return parts.join(", ");
}
