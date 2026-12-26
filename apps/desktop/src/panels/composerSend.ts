import type { Chip } from "../sessions/attachments.ts";
import type { KeptStore } from "../sessions/keptDrafts.ts";

export type ComposerDraft = { text: string; chips: Chip[] };

export const NO_CHIPS: Chip[] = [];
export const NO_FAILED_DRAFTS: readonly ComposerDraft[] = [];

export const failedDraftsKey = (draftKey: string): string => `${draftKey}:failed`;

export function isEmptyDraft({ text, chips }: ComposerDraft): boolean {
  return text.length === 0 && chips.length === 0;
}

function readDraft(store: KeptStore, draftKey: string): ComposerDraft {
  return { text: store.read(draftKey, ""), chips: store.read(`${draftKey}:chips`, NO_CHIPS) };
}

function writeDraft(store: KeptStore, draftKey: string, draft: ComposerDraft): void {
  store.write(draftKey, draft.text, "");
  store.write(`${draftKey}:chips`, draft.chips, NO_CHIPS);
}

/**
 * Determines whether sending is allowed based on ready state and offline status
 * 
 * @param ready - Whether the composer is ready to send
 * @param offline - Whether the connection is offline
 * @returns true if sending is allowed
 */
export function canSend(ready: boolean, offline: boolean): boolean {
  return ready && !offline;
}
/** Keep a refused draft and its chips together in the composer it came from. */
export function retainFailedDraft(store: KeptStore, draftKey: string, sent: ComposerDraft): void {
  if (isEmptyDraft(sent)) return; // A comment-only send leaves its comments in place.
  if (isEmptyDraft(readDraft(store, draftKey))) {
    writeDraft(store, draftKey, sent);
  } else {
    store.write(failedDraftsKey(draftKey), (failed) => [...failed, sent], NO_FAILED_DRAFTS);
  }
}

/** Move one failed draft back into an empty composer for review before retrying. */
export function restoreFailedDraft(store: KeptStore, draftKey: string): boolean {
  const key = failedDraftsKey(draftKey);
  const [first, ...rest] = store.read(key, NO_FAILED_DRAFTS);
  if (!first || !isEmptyDraft(readDraft(store, draftKey))) return false;
  writeDraft(store, draftKey, first);
  store.write(key, rest, NO_FAILED_DRAFTS);
  return true;
}

/** The key that sends, as the placeholder and the Send tooltip both name it (Settings → Chat → Send with). */
export const sendKeyLabel = (sendKey: "enter" | "mod-enter"): string => (sendKey === "enter" ? "Enter" : "Ctrl+Enter");
