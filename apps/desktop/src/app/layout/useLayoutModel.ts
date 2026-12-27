// Where the panels are: the global layout and each environment's own (shapes.ts), the panels in
// windows of their own, and the layout presets being exported or imported.

import { WebviewWindow } from "@tauri-apps/api/webviewWindow";
import { useRef, useState, type RefObject } from "react";

import type { DaemonClient, SessionState } from "@imperium/client";

import type { Arrangement } from "../../layout/arrangement";
import type { LayoutPreset } from "../../layout/presets";
import { activeShape, editShape, hasOverride, type Shapes } from "../../layout/shapes";
import type { DetachedPanel, Layout } from "../../layout/state";
import { useRepoLayout } from "../../layout/useRepoLayout";
import type { LayoutNotice } from "../../settings/LayoutRows";
import { insideTauri } from "../../daemon/connection";
import { emitPanelEvent, panelLabel } from "../../shared/panelWindows";
import { dockPanel } from "./dockPanel.ts";

/** The layout state of the window and the edits made to it. */
export type LayoutModel = ReturnType<typeof useLayoutModel>;

/** What the layout follows of the rest of the window. */
export type LayoutInputs = {
  /** The layout as it was saved, read once. */
  saved: Layout;
  client: DaemonClient | null;
  envId: string | null;
  /** The selected environment for edits that run later, so an edit lands on the environment it was made in. */
  envIdRef: RefObject<string | null>;
  selected: string | null;
  allSessions: SessionState[];
};

/** Holds the layout: which panels sit where, which are closed, which are modules, which are in windows. */
export function useLayoutModel({ saved, client, envId, envIdRef, selected, allSessions }: LayoutInputs) {
  /** The global layout (which panels sit where, which are closed, which are modules) and the environments' own (shapes.ts). */
  const [shapes, setShapes] = useState<Shapes>({
    global: { arrangement: saved.arrangement, hidden: saved.hidden, modules: saved.modules },
    overrides: saved.overrides,
  });
  // What applies to the selected environment: its own layout when it has one, else the global one.
  const shape = activeShape(shapes, envId);
  const projectLayout = hasOverride(shapes, envId);
  const repoLayout = useRepoLayout(client, envId, selected, allSessions, setShapes);
  /** Panel edits go to the selected environment's own layout when it has one, else the global layout. */
  const setArrangement = (next: Arrangement | null) => setShapes((all) => editShape(all, envIdRef.current, { arrangement: next }));
  const setHidden = (update: (all: string[]) => string[]) =>
    setShapes((all) => editShape(all, envIdRef.current, { hidden: update(activeShape(all, envIdRef.current).hidden) }));
  const [detached, setDetached] = useState<Record<string, DetachedPanel>>(saved.detached);
  // Panels whose windows this session has opened, so each opens once.
  const opened = useRef(new Set<string>());
  /** What the last preset export or import did, shown in Settings → Panels. */
  const [presetNotice, setPresetNotice] = useState<LayoutNotice | null>(null);
  /** A preset file that was read and is valid, waiting for the user to confirm replacing the layout. */
  const [pendingPreset, setPendingPreset] = useState<LayoutPreset | null>(null);

  const closePanel = (id: string) => setHidden((all) => (all.includes(id) ? all : [...all, id]));
  const togglePanel = (id: string, open: boolean) =>
    setHidden((all) => (open ? all.filter((panel) => panel !== id) : all.includes(id) ? all : [...all, id]));
  /** Moves a panel to its own window (useDetachedWindows opens it). */
  const detach = (id: string) => setDetached((all) => (all[id] ? all : { ...all, [id]: { pinned: false } }));
  const forget = (id: string) => {
    opened.current.delete(id);
    setDetached(({ [id]: _gone, ...rest }) => rest);
  };
  /** Docks a panel from the main window, which also closes its window. */
  const dock = (id: string) =>
    void dockPanel(
      id,
      (panel) => emitPanelEvent({ kind: "close", id: panel }),
      async () => insideTauri() && (await WebviewWindow.getByLabel(panelLabel(id))) !== null,
      forget,
    );
  return {
    shapes,
    setShapes,
    shape,
    projectLayout,
    repoLayout,
    envIdRef,
    setArrangement,
    detached,
    setDetached,
    opened,
    presetNotice,
    setPresetNotice,
    pendingPreset,
    setPendingPreset,
    closePanel,
    togglePanel,
    detach,
    forget,
    dock,
  };
}
