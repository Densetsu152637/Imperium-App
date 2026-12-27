// Harnesses a session's model wrote and the approvals for them (RH-12). All of this text is
// untrusted: it is shown as plain text, with characters that could hide or reorder it escaped.

import type { HarnessAuthority, HarnessDecision } from "@imperium/protocol";

/** Control characters (except line break and tab) and characters that hide or reorder text. */
// eslint-disable-next-line no-control-regex
const HIDDEN = /[\u0000-\u0008\u000B-\u001F\u007F-\u009F\u00AD\u061C\u180E\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u206F\uFEFF\uFFF9-\uFFFB\u{E0000}-\u{E007F}]/gu;

export function escapeHidden(text: string): string {
  return text.replace(HIDDEN, (c) => `\\u{${c.codePointAt(0)!.toString(16)}}`);
}

/** A permission summary as a one-line headline and, when it has more lines, the rest for a code well. */
export function splitSummary(summary: string): { headline: string; body?: string } {
  const text = escapeHidden(summary);
  const cut = text.indexOf("\n");
  if (cut < 0) return { headline: text };
  return { headline: text.slice(0, cut), body: text.slice(cut + 1) };
}

export function describeHarnessAuthority(authority: HarnessAuthority): string {
  const list = (items: string[]) => (items.length === 0 ? "none" : items.join(", "));
  const budget = [
    authority.tokens === null ? null : `${authority.tokens} tokens`,
    authority.cost_usd === null ? null : `$${authority.cost_usd.toFixed(2)}`,
  ].filter((part) => part !== null);
  return escapeHidden(
    `tools: ${list(authority.tools)}; mode: ${authority.mode}; folders: ${list(authority.folders)}; ` +
      `budget: ${budget.length === 0 ? "no cap of its own" : budget.join(", ")}`,
  );
}

export function describeHarnessApproval(event: {
  name: string;
  version: number | null;
  authority: HarnessAuthority;
  decision: HarnessDecision;
}): string {
  const verdict = { once: "approved once", session: "approved for this session", denied: "denied" }[event.decision];
  const version = event.version === null ? "" : ` v${event.version}`;
  return `Harness ${escapeHidden(event.name)}${version} ${verdict} (${describeHarnessAuthority(event.authority)})`;
}

/** The packages a session's transcript shows as written, each at its newest version, by name. */
export function authoredPackages(entries: readonly { kind: string }[]): { name: string; version: number }[] {
  const newest = new Map<string, number>();
  for (const entry of entries) {
    if (entry.kind !== "harness") continue;
    const { name, version } = entry as { kind: string; name: string; version: number };
    newest.set(name, Math.max(version, newest.get(name) ?? 0));
  }
  return [...newest].map(([name, version]) => ({ name, version })).sort((a, b) => a.name.localeCompare(b.name));
}

/** A conversation that holds secret data, and the event of the message to fork before (the last
 * one of the user's when the label came). */
export type Labelled = { before: number | null };

/** The main conversation's number in `conversation_labelled` events. */
const MAIN_CONVERSATION = 1;

export function applyLabelled(
  labelled: Labelled | null,
  rootEvent: { type: string; conversation?: number },
  entries: readonly { kind: string; event?: number }[],
): Labelled | null {
  if (rootEvent.type === "conversation_declassified") return null;
  if (rootEvent.type !== "conversation_labelled" || rootEvent.conversation !== MAIN_CONVERSATION || labelled) return labelled;
  return { before: entries.findLast((entry) => entry.kind === "user")?.event ?? null };
}

/** What a replayed turn says went differently or was withheld, one line each. */
export function replayNotes(result: {
  ok: boolean;
  diverged: string[];
  redacted: number;
  error: string | null;
  events_omitted: number;
}): string[] {
  const notes = [result.ok ? "The turn went as it was recorded." : "The turn did not replay as recorded."];
  if (result.diverged.length > 0) notes.push(`Diverged at ${escapeHidden(result.diverged.join(" / "))}.`);
  if (result.error) notes.push(escapeHidden(result.error));
  notes.push(`Redacted bodies: ${result.redacted}.`);
  if (result.events_omitted > 0) notes.push(`${result.events_omitted} later events are not shown.`);
  return notes;
}
