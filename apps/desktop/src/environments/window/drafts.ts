// Small drafts typed inside the environment window (a note, a new scheduled task): their parts
// report them here, so closing the window asks before they are lost.

import { createContext, useContext, useEffect } from "react";

export const DraftContext = createContext<(key: string, dirty: boolean) => void>(() => undefined);

export function useReportDraft(key: string, dirty: boolean): void {
  const report = useContext(DraftContext);
  useEffect(() => {
    report(key, dirty);
    return () => report(key, false);
  }, [report, key, dirty]);
}

/** Asks a yes-or-no question (`useConfirm` of the UI package). */
export type Confirm = (question: { title: string; body: string; confirmLabel: string; cancelLabel: string }) => Promise<boolean>;

/** Runs `leave`, which drops unsaved text, after asking when there is some. */
export function discardThen(dirty: boolean, confirm: Confirm, leave: () => void): void {
  if (!dirty) return leave();
  void confirm({
    title: "Discard changes?",
    body: "Your unsaved changes will be lost.",
    confirmLabel: "Discard changes",
    cancelLabel: "Keep editing",
  }).then((discard) => {
    if (discard) leave();
  });
}
