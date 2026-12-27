// The pure rules of quick fixes and format on save (66/E12): which edit goes into the open buffer,
// which files are only reviewed, and when a save formats or fixes (test/lang-edits.test.ts).

import type { LangFileEdit, LangResponse } from "@imperium/protocol";

export type OfferedAction = { id: string; title: string; preferred: boolean };

/** The server's actions as offered, the preferred ones first. Untrusted: odd entries are left out. */
export function offeredActions(result: unknown): OfferedAction[] {
  if (!Array.isArray(result)) return [];
  const actions = result.flatMap((one: { id?: unknown; title?: unknown; preferred?: unknown } | null) =>
    one && typeof one.id === "string" && typeof one.title === "string" ? [{ id: one.id, title: one.title, preferred: one.preferred === true }] : [],
  );
  return [...actions.filter((one) => one.preferred), ...actions.filter((one) => !one.preferred)];
}

export type Plan = { buffer?: string; review: LangFileEdit[]; refused: string[] };

const slashes = (path: string): string => path.replaceAll("\\", "/");

/** The open file's new text goes to its buffer; every other file waits for review. */
export function planEdits(response: Pick<LangResponse, "held_edits" | "refused">, open: string): Plan {
  const own = slashes(open);
  const plan: Plan = { review: [], refused: [...response.refused] };
  for (const edit of response.held_edits) {
    if (slashes(edit.path) === own) plan.buffer = edit.text;
    else plan.review.push(edit);
  }
  return plan;
}

/** The one replaced range between two texts, so an edit is one undo step; null when they are equal. */
export function minimalChange(before: string, after: string): { from: number; to: number; insert: string } | null {
  if (before === after) return null;
  let from = 0;
  while (from < before.length && from < after.length && before[from] === after[from]) from += 1;
  let end = 0;
  while (end < before.length - from && end < after.length - from && before[before.length - 1 - end] === after[after.length - 1 - end]) end += 1;
  return { from, to: before.length - end, insert: after.slice(from, after.length - end) };
}

export type OnSave = "off" | "explicit" | "always";
export type SaveModes = { format: OnSave; fix: OnSave };

/** `format_on_save` and `fix_on_save` of a language: the user's own layer only, else off. */
export function saveModes(entries: readonly { key: string; value: unknown; source: string }[], language: string | null): SaveModes {
  const mode = (name: string): OnSave => {
    const entry = entries.find((one) => one.key === `editor.lang.${language}.${name}`);
    return entry?.source === "user" && (entry.value === "explicit" || entry.value === "always") ? entry.value : "off";
  };
  return { format: mode("format_on_save"), fix: mode("fix_on_save") };
}

export const runsOnSave = (mode: OnSave, explicit: boolean): boolean => mode === "always" || (mode === "explicit" && explicit);

export const SAVE_TIMEOUT_MS = 2000;

/** `work`, or `null` when it takes longer than `ms`; `late()` turns true so it can hold back. */
export async function within<T>(ms: number, work: (late: () => boolean) => Promise<T>): Promise<T | null> {
  let expired = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const limit = new Promise<null>((resolve) => {
    timer = setTimeout(() => {
      expired = true;
      resolve(null);
    }, ms);
  });
  try {
    return await Promise.race([work(() => expired), limit]);
  } finally {
    clearTimeout(timer);
  }
}
