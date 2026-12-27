// The model of unsaved drafts in the Settings window (unsavedEdits.tsx draws and wires it): which
// panes hold a draft, how they are named in the question, and saving them all.

/** One pane's unsaved draft: its name, and the save that resolves `true` once it is saved. */
export type PendingEdit = { label: string; save: () => Promise<boolean> };

/** Every pane's unsaved draft, by pane id. */
export type PendingEdits = Readonly<Record<string, PendingEdit>>;

/** The panes with unsaved drafts, as a phrase: "Permissions", "Permissions and Budgets", "A, B and C". */
export function pendingNames(edits: PendingEdits): string {
  const labels = Object.values(edits).map((edit) => edit.label);
  if (labels.length <= 1) return labels[0] ?? "";
  return `${labels.slice(0, -1).join(", ")} and ${labels[labels.length - 1]}`;
}

/** Adds, replaces or removes one pane's draft, returning the same object when nothing changed. */
export function withEdit(edits: PendingEdits, pane: string, edit: PendingEdit | null): PendingEdits {
  if (edit === null) {
    if (!(pane in edits)) return edits;
    const { [pane]: _removed, ...rest } = edits;
    return rest;
  }
  return { ...edits, [pane]: edit };
}

/**
 * Saves every draft in turn. Resolves the panes whose save failed (empty when all saved); a pane
 * that fails shows its own error, so the user is taken there.
 */
export async function saveAll(edits: PendingEdits): Promise<string[]> {
  const failed: string[] = [];
  for (const [pane, edit] of Object.entries(edits)) {
    const saved = await edit.save().catch(() => false);
    if (!saved) failed.push(pane);
  }
  return failed;
}

/** The settings section of an edit's key: a pane with two drafts reports them as `section:name`. */
export const sectionOf = (key: string): string => key.split(":")[0];
