// Imperium's own window frame, seen from the page (src-tauri/src/window_frame.rs): which frame the
// window was built with, the title bar's drag region, and on Windows the minimise, maximise or
// restore, and close buttons.

import { getCurrentWindow, type Window } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";

import { IconButton } from "@imperium/ui";

/** The custom frame a window was built with, or null for the system's own. */
export type FrameInEffect = "windows" | "mac" | null;

/** What the shell's script said about this window. The saved choice may differ until the next start. */
export function frameInEffect(page: object = globalThis): FrameInEffect {
  const said = (page as { __IMPERIUM_WINDOW_FRAME__?: unknown }).__IMPERIUM_WINDOW_FRAME__;
  return said === "windows" || said === "mac" ? said : null;
}

/**
 * The attribute that makes an element drag the window and maximise it on double-click. It is bare,
 * so only a press on the element itself counts, never one on what it holds.
 */
export const dragRegion = (frame: FrameInEffect) => (frame === null ? {} : { "data-tauri-drag-region": "" });

/** What the buttons use of the window. */
export type FrameWindow = Pick<Window, "minimize" | "toggleMaximize" | "close" | "isMaximized" | "onResized">;

/**
 * The three buttons. Close asks the window to close, as the system's button does, so the
 * unsaved-edits guard (editor/CloseGuard.tsx) answers it.
 */
export function WindowButtons({ maximized, target }: { maximized: boolean; target: () => FrameWindow }) {
  return (
    <div className="window-controls">
      <IconButton icon={Minus} label="Minimise" onClick={() => void target().minimize().catch(() => undefined)} />
      <IconButton icon={maximized ? Copy : Square} label={maximized ? "Restore" : "Maximise"} onClick={() => void target().toggleMaximize().catch(() => undefined)} />
      <IconButton icon={X} className="window-close" label="Close" onClick={() => void target().close().catch(() => undefined)} />
    </div>
  );
}

/** The buttons of this window, following whether it is maximised. */
export function WindowControls() {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    const window = getCurrentWindow();
    let live = true;
    const read = () =>
      void window
        .isMaximized()
        .then((now) => live && setMaximized(now))
        .catch(() => undefined);
    read();
    const stop = window.onResized(read);
    return () => {
      live = false;
      void stop.then((unlisten) => unlisten()).catch(() => undefined);
    };
  }, []);
  return <WindowButtons maximized={maximized} target={getCurrentWindow} />;
}
