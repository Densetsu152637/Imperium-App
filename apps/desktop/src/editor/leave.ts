// Asking before unsaved text is left behind (D16). The editor's tab strip registers the dialog;
// with none on screen nothing is asked, as the text stays in memory. A reload of the window, which
// would lose it, is held by the browser's own question.

import { cell } from "../shared/cell.ts";
import { dirtyFiles } from "./buffers.ts";

export type LeaveAsker = (then: () => void) => void;

const registered = cell<LeaveAsker | null>(null);

export function registerLeaveAsker(asker: LeaveAsker): () => void {
  registered.set(asker);
  return () => {
    if (registered.get() === asker) registered.set(null);
  };
}

const quitting = cell<LeaveAsker | null>(null);

export function registerQuitAsker(asker: LeaveAsker): () => void {
  quitting.set(asker);
  return () => {
    if (quitting.get() === asker) quitting.set(null);
  };
}

/** Runs `then` (an app restart, which ends every window) once no window would lose unsaved text. */
export function requestEditorQuit(then: () => void): void {
  const asker = quitting.get();
  if (asker) asker(then);
  else requestEditorLeave(then);
}

/** Runs `then` (a session switch) once the unsaved files have been dealt with. */
export function requestEditorLeave(then: () => void): void {
  const asker = registered.get();
  if (asker && dirtyFiles().length > 0) asker(then);
  else then();
}

if (typeof window !== "undefined") {
  window.addEventListener("beforeunload", (event) => {
    if (dirtyFiles().length > 0) event.preventDefault();
  });
}
