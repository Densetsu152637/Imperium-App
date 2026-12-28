// Imperium's own window frame, seen from the page (src-tauri/src/window_frame.rs): which frame the
// window was built with, the title bar's drag region, and on Windows the minimise, maximise or
// restore, and close buttons. It also tells the stylesheet how much room the bar takes.

import { getCurrentWindow, type Window } from "@tauri-apps/api/window";
import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";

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

/** The page's element that carries the measures, and what tells of a change of size. */
type Measured = { style: Pick<CSSStyleDeclaration, "setProperty" | "removeProperty"> };
type Watcher = new (changed: () => void) => { observe(target: Element): void; disconnect(): void };

/**
 * Keeps `--titlebar-bottom` (the bar's lower edge) and `--window-controls-room` (from the window
 * buttons' left edge to the window's right edge) on `root`, for the scrims of shell/titlebar.css.
 * The bar changes size with the window, the interface scale and the density.
 */
export function followTitlebar(bar: Element, root: Measured, viewportWidth: () => number, Observer: Watcher): () => void {
  const measure = () => {
    root.style.setProperty("--titlebar-bottom", `${bar.getBoundingClientRect().bottom}px`);
    const controls = bar.querySelector(".window-controls");
    if (controls) root.style.setProperty("--window-controls-room", `${viewportWidth() - controls.getBoundingClientRect().left}px`);
  };
  measure();
  const observer = new Observer(measure);
  observer.observe(bar);
  return () => {
    observer.disconnect();
    root.style.removeProperty("--titlebar-bottom");
    root.style.removeProperty("--window-controls-room");
  };
}

/** Measures the bar it is drawn in. */
export function TitlebarRoom() {
  const mark = useRef<HTMLSpanElement>(null);
  useLayoutEffect(() => {
    const bar = mark.current?.parentElement;
    if (!bar) return undefined;
    return followTitlebar(bar, document.documentElement, () => document.documentElement.clientWidth, ResizeObserver);
  }, []);
  return <span ref={mark} hidden />;
}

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
