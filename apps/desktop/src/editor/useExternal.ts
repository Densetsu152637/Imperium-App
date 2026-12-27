// Finds a change no tool result announced: a `files.stat` of the file on screen every 2 s, only
// while the window has the focus.

import { useEffect, useRef } from "react";
import type { FileStat } from "@imperium/protocol";

export function useExternal(stat: () => Promise<FileStat | undefined>, known: string | undefined, changed: () => void, gone: () => void): void {
  const latest = useRef({ stat, known, changed, gone });
  latest.current = { stat, known, changed, gone };
  useEffect(() => {
    let busy = false;
    let live = true;
    const timer = window.setInterval(() => {
      if (busy || !document.hasFocus() || document.visibilityState !== "visible") return;
      busy = true;
      latest.current
        .stat()
        .then((found) => {
          if (!live || !found) return;
          if (!found.exists) latest.current.gone();
          else if (found.hash !== undefined && latest.current.known !== undefined && found.hash !== latest.current.known) latest.current.changed();
        })
        // The next tick asks again.
        .catch(() => undefined)
        .finally(() => (busy = false));
    }, 2000);
    return () => {
      live = false;
      window.clearInterval(timer);
    };
  }, []);
}
