// Asks before a window's unsaved text is thrown away: closing a window ends its page, and closing
// the main window or restarting the app ends every window. Buffers are per window, so the main
// window asks the detached ones what they hold.

import { getAllWebviewWindows } from "@tauri-apps/api/webviewWindow";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "react";

import { Notice } from "@imperium/ui";
import { insideTauri } from "../daemon/connection";
import { emitPanelEvent, listenPanelEvents } from "../shared/panelWindows";
import { bufferKey, dirtyFiles, getBuffer } from "./buffers.ts";
import { saveBuffer } from "./headless.ts";
import { registerQuitAsker } from "./leave.ts";
import { closeQuestion, type Elsewhere } from "./unsaved.ts";

/** How long a detached window has to say what it holds before it counts as unknown. */
const ANSWER_MS = 2000;

async function askDetached(): Promise<Elsewhere[]> {
  const labels = (await getAllWebviewWindows()).map((window) => window.label).filter((label) => label.startsWith("panel-"));
  if (labels.length === 0) return [];
  const counts = new Map<string, number>();
  await new Promise<void>((done) => {
    const finish = () => {
      window.clearTimeout(timer);
      stop();
      done();
    };
    const stop = listenPanelEvents((event) => {
      if (event.kind !== "unsaved") return;
      counts.set(event.label, event.count);
      if (labels.every((label) => counts.has(label))) finish();
    });
    const timer = window.setTimeout(finish, ANSWER_MS);
    // Sent again while waiting: the listener above may not be in place for the first one.
    emitPanelEvent({ kind: "unsaved-ask" });
    window.setTimeout(() => emitPanelEvent({ kind: "unsaved-ask" }), ANSWER_MS / 4);
  });
  return labels.map((label) => ({ label, count: counts.get(label) ?? null }));
}

async function saveAll(): Promise<string | null> {
  for (const place of dirtyFiles()) {
    const buffer = getBuffer(bufferKey(place.sessionId, place.root, place.path));
    if (!buffer) continue;
    const failed = await saveBuffer(place, buffer);
    if (failed !== null) return failed === "ask" ? `Save ${place.path} in the editor first: it needs a confirmation.` : `${place.path}: ${failed}`;
  }
  return null;
}

/**
 * `main` also speaks for the detached windows. `onClose` runs just before this window is closed.
 * This is the window's only close listener: Tauri destroys the window after any listener that does
 * not prevent the close.
 */
export function CloseGuard({ main, onClose }: { main: boolean; onClose?: () => void }) {
  const [asked, setAsked] = useState<{ canSave: boolean; text: string; then: () => void } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const closing = useRef(onClose);
  closing.current = onClose;

  useEffect(() => {
    if (!insideTauri()) return;
    const current = getCurrentWindow();
    const ask = async (then: () => void) => {
      const elsewhere = main ? await askDetached().catch((): Elsewhere[] => [{ label: "", count: null }]) : [];
      const question = closeQuestion(dirtyFiles().length, elsewhere);
      setProblem(null);
      if (question === null) then();
      else {
        setAsked({ ...question, then });
        // Asked from another window (docking, quitting), the question must still be in sight.
        void current.unminimize().then(() => current.setFocus()).catch(() => undefined);
      }
    };
    const stopClose = current.onCloseRequested((event) => {
      event.preventDefault();
      void ask(() => {
        closing.current?.();
        void current.destroy();
      });
    });
    const stopQuit = main ? registerQuitAsker((then) => void ask(then)) : () => undefined;
    const stopAsk = main
      ? () => undefined
      : listenPanelEvents((event) => {
          if (event.kind === "unsaved-ask") emitPanelEvent({ kind: "unsaved", label: current.label, count: dirtyFiles().length });
        });
    return () => {
      void stopClose.then((unlisten) => unlisten()).catch(() => undefined);
      stopQuit();
      stopAsk();
    };
  }, [main]);

  if (!asked) return null;
  const goOn = () => {
    setAsked(null);
    asked.then();
  };
  const save = async () => {
    const failed = await saveAll();
    if (failed === null) goOn();
    else setProblem(failed);
  };
  return (
    <div role="alertdialog" aria-label="Unsaved changes" className="close-guard">
      <Notice
        tone="warn"
        title="Unsaved changes"
        action={
          <>
            {asked.canSave && (
              <button type="button" onClick={() => void save()}>
                Save all
              </button>
            )}
            <button type="button" className="danger" onClick={goOn}>
              Close without saving
            </button>
            <button type="button" autoFocus onClick={() => setAsked(null)}>
              Cancel
            </button>
          </>
        }
      >
        {asked.text}
      </Notice>
      {problem && <p role="alert">{problem}</p>}
    </div>
  );
}
