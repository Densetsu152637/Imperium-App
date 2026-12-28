// A detached panel's window: the panel fills it under a slim header with the panel's own
// primary action, a Pin toggle (always on top), and a Dock button, both icon-only; the panel's
// secondary actions are in a ⋯ menu. The window never writes the layout; pinning, moving, and
// docking are reported to the main window (panelWindows.ts), which does.

import { RecordingIndicator } from "../components/RecordingIndicator";
import { SpeakingAnnouncer } from "../components/SpeakingAnnouncer";
import { PanelLeftClose, Pin } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";

import { CloseGuard } from "../editor/CloseGuard";
import { IconButton } from "../components/IconButton";
import { LoadingState } from "../components/LoadingState";
import { Menu } from "../components/Menu";
import { insideTauri } from "../daemon/connection";
import { emitPanelEvent, listenPanelEvents } from "../shared/panelWindows";
import type { PanelSpec } from "./Columns";
import { getLayout } from "./state";

const BOUNDS_DELAY_MS = 400;

/** Window behaviour for one detached panel: pin state, bounds reports, docking on close. */
function usePanelWindow(id: string) {
  const [pinned, setPinned] = useState(() => getLayout().detached[id]?.pinned ?? false);
  const tauri = insideTauri();
  // Whether the main window already knows this panel is docked.
  const docked = useRef(false);

  // In the app, closing asks about unsaved files first (CloseGuard) and only then reports the dock.
  const reportDocked = useCallback(() => {
    if (!docked.current) emitPanelEvent({ kind: "dock", id });
    docked.current = true;
  }, [id]);

  const dock = useCallback(() => {
    if (tauri) void getCurrentWindow().close();
    else {
      reportDocked();
      window.close();
    }
  }, [reportDocked, tauri]);

  const togglePin = () => {
    const next = !pinned;
    setPinned(next);
    emitPanelEvent({ kind: "pinned", id, pinned: next });
    if (tauri) getCurrentWindow().setAlwaysOnTop(next).catch(() => setPinned(!next));
  };

  // The main window asks for this window to close when the panel is docked from Settings.
  useEffect(
    () =>
      listenPanelEvents((event) => {
        if (event.kind !== "close" || event.id !== id) return;
        if (tauri) void getCurrentWindow().close();
        else window.close();
      }),
    [id, tauri],
  );

  useEffect(() => {
    if (!tauri) return;
    const win = getCurrentWindow();
    let timer: number | undefined;
    const report = () => {
      window.clearTimeout(timer);
      timer = window.setTimeout(async () => {
        try {
          const [position, size, scale] = await Promise.all([win.outerPosition(), win.innerSize(), win.scaleFactor()]);
          const at = position.toLogical(scale);
          const area = size.toLogical(scale);
          emitPanelEvent({ kind: "bounds", id, bounds: { x: at.x, y: at.y, width: area.width, height: area.height } });
        } catch {
          // The window went away while measuring.
        }
      }, BOUNDS_DELAY_MS);
    };
    const stops = [win.onMoved(report), win.onResized(report)];
    return () => {
      window.clearTimeout(timer);
      stops.forEach((stop) => void stop.then((unlisten) => unlisten()).catch(() => undefined));
    };
  }, [id, tauri]);

  // Closing with the OS button docks the panel, so the main window shows it again. (Quitting
  // from the main window ends the process without closing this window, so it reopens next start.)
  useEffect(() => {
    if (tauri) return;
    window.addEventListener("pagehide", reportDocked);
    return () => window.removeEventListener("pagehide", reportDocked);
  }, [reportDocked, tauri]);

  return { pinned, togglePin, dock, reportDocked, canPin: tauri };
}

export function PanelWindow({ id, panel }: { id: string; panel: PanelSpec | null }) {
  const { pinned, togglePin, dock, reportDocked, canPin } = usePanelWindow(id);
  const title = panel?.title ?? id;

  useEffect(() => {
    document.title = `${title} — Imperium`;
  }, [title]);

  return (
    <section className="panel panel-window" data-panel={id} aria-labelledby={`panel-${id}`}>
      <header className="panel-header">
        <h2 id={`panel-${id}`}>{title}</h2>
        <RecordingIndicator />
        <SpeakingAnnouncer />
        {panel?.actions}
        {panel?.menu && panel.menu.length > 0 && (
          <Menu label={`${title} options`} items={panel.menu} className="panel-menu-button" />
        )}
        {canPin && (
          <IconButton
            icon={Pin}
            size="sm"
            className="panel-tool panel-pin"
            onClick={togglePin}
            aria-pressed={pinned}
            label="Keep above other windows"
            tooltip={pinned ? "Pinned above other windows; click to unpin" : "Keep above other windows"}
          />
        )}
        <IconButton icon={PanelLeftClose} size="sm" className="panel-tool" onClick={dock} label="Dock" tooltip="Dock: return to the main window" />
      </header>
      <CloseGuard main={false} onClose={reportDocked} />
      <div className="panel-body">{panel?.body ?? <LoadingState />}</div>
    </section>
  );
}
