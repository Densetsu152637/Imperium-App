// What closing a window, or restarting the app, would throw away. Pure, so it is tested without
// a window.

/** A detached window's answer: how many unsaved files it holds, or null when it did not answer. */
export type Elsewhere = { label: string; count: number | null };

/** Why the user must be asked before going on, or null when nothing would be lost. */
export function closeQuestion(own: number, elsewhere: readonly Elsewhere[]): { canSave: boolean; text: string } | null {
  const dirty = elsewhere.some((window) => window.count !== null && window.count > 0);
  const silent = elsewhere.some((window) => window.count === null);
  if (own === 0 && !dirty && !silent) return null;
  const lines = [
    own > 0 ? "Some files in this window have changes that are not saved." : "",
    dirty ? "A detached window has files with changes that are not saved. Save them there first." : "",
    silent ? "A detached window did not answer, so it may have changes that are not saved." : "",
  ];
  return { canSave: own > 0 && !dirty && !silent, text: lines.filter(Boolean).join(" ") };
}
