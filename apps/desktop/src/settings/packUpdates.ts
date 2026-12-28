// Settings → Agents and workflow: reviewing the updates of outside instruction packs (`packs.*`).
// What the screen shows and sends; the pack's text is only ever data here.

import type { PackDiffResult, PackFinding, PackRow } from "@imperium/protocol";

import { lineKind, type LineKind } from "../review/review.ts";

/** The command line that adds a source; the app has no way to add one. */
export const ADD_SOURCE_COMMAND = "imperium pack add-source <name> <git-url>";

/** The path of the finding that says there is nothing to compare with; it is about no file. */
export const BASELINE_PATH = "pinned version";

export const shortHash = (hash: string): string => hash.slice(0, 12);

export interface ShownFinding {
  path: string;
  text: string;
}

/** Every finding of a diff: those that may loosen what agents must do, then the notes. */
export function findingsOf(diff: PackDiffResult): { loosening: ShownFinding[]; notes: ShownFinding[] } {
  const all = diff.files.flatMap((file) => file.findings.map((finding: PackFinding) => ({ path: file.path, ...finding })));
  const shown = (loosening: boolean) => all.filter((finding) => finding.loosening === loosening).map(({ path, text }) => ({ path, text }));
  return { loosening: shown(true), notes: shown(false) };
}

export interface DiffLine {
  text: string;
  kind: LineKind;
}

/**
 * A file's diff as lines. A leading pair of file headers (`--- ` then `+++ `) is neither an added
 * nor a removed line.
 */
export function diffLines(diff: string): DiffLine[] {
  if (diff === "") return [];
  const lines = diff.split("\n");
  const headed = lines[0]?.startsWith("--- ") === true && lines[1]?.startsWith("+++ ") === true;
  return lines.map((text, index) => ({ text, kind: headed && index < 2 ? "ctx" : lineKind(text) }));
}

/** Added and removed lines of `diff`, headers left out. */
export function changedCounts(diff: string): { added: number; removed: number } {
  const lines = diffLines(diff);
  const count = (kind: LineKind) => lines.filter((line) => line.kind === kind).length;
  return { added: count("add"), removed: count("del") };
}

/** Accept waits for the user's tick when anything may loosen what agents must do. */
export function canAccept(diff: PackDiffResult, ticked: boolean): boolean {
  return findingsOf(diff).loosening.length === 0 || ticked;
}

export type Call = <Result>(method: string, params: unknown) => Promise<Result>;

export type Accepted =
  | { outcome: "accepted"; row: PackRow }
  /** The pending version is no longer the one on screen; `diff` is the new one, if there is one. */
  | { outcome: "changed"; diff: PackDiffResult | null }
  | { outcome: "failed"; message: string };

export const messageOf = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/**
 * Accepts the version whose diff is on screen (`shown`). The daemon refuses any other hash; then
 * the diff is read again, so the screen can say that the version changed.
 */
export async function acceptShown(
  read: Call,
  decide: Call,
  name: string,
  shown: PackDiffResult,
  ticked: boolean,
  full: boolean,
): Promise<Accepted> {
  if (!canAccept(shown, ticked)) return { outcome: "failed", message: "Confirm that you read the changes that may loosen the rules." };
  try {
    const row = await decide<PackRow>("packs.accept", {
      name,
      hash: shown.hash,
      loosening_confirmed: findingsOf(shown).loosening.length > 0 && ticked,
    });
    return { outcome: "accepted", row };
  } catch (error) {
    const now = await read<PackDiffResult>("packs.diff", { name, full }).catch(() => null);
    if (now?.hash === shown.hash) return { outcome: "failed", message: messageOf(error) };
    // With no readable diff, only a list without this pending version proves it changed.
    if (!now) {
      const rows = await read<PackRow[]>("packs.list", {}).catch(() => null);
      const pending = rows?.find((row) => row.name === name)?.pending?.hash;
      if (!rows || pending === shown.hash) return { outcome: "failed", message: messageOf(error) };
    }
    return { outcome: "changed", diff: now };
  }
}
