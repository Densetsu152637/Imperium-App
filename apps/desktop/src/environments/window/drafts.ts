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
