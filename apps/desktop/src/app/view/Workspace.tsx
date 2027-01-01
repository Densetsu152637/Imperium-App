// The workspace of the main window: the panel editor's bar while it is on, and the columns of
// panels with the sheet a narrow window opens over them.

import { Check, Plus } from "lucide-react";

import { Columns } from "../../layout/Columns";
import { PanelPicker } from "../../layout/PanelPicker";
import { SheetBehaviour, SheetScrim } from "../../layout/Sheet";
import { restorablePanels } from "../../layout/closedPanels";
import { dropProjectLayout, saveProjectLayout } from "../layout/presetActions";
import type { WorkspaceView } from "../layout/workspaceView";
import type { AppModel } from "../useAppModel";

/** What the workspace takes of the window. */
export type WorkspaceProps = { app: Pick<AppModel, "state" | "panels" | "placement">; view: WorkspaceView };

/** The bar shown while the panel editor is on: how to move panels, and the layout's own actions. */
export function LayoutEditorBar({ app }: Pick<WorkspaceProps, "app">) {
  const { layout } = app.state;
  const { envId } = app.state.envs;
  const { projectLayout } = layout;
  return (
    <div className="layout-editor-bar" role="region" aria-label="Layout editor">
      <span className="muted">
        Drag a panel by its header to move it: to a column's edge for a new column, onto the middle of another panel to show a mod's panel inside it, or
        out to a window. The ⋯ menu's Move entries do the same from the keyboard.
      </span>
      <PanelPicker
        panels={restorablePanels(app.panels.everyPanel, layout.shape.hidden, layout.detached)}
        onRestore={(id) => layout.togglePanel(id, true)}
      />
      {envId && !projectLayout && (
        <button className="ghost small" onClick={saveProjectLayout(layout)}>
          Save as project layout
        </button>
      )}
      {projectLayout && (
        <button className="ghost small" onClick={dropProjectLayout(layout)}>
          Use global layout
        </button>
      )}
      <button className="ghost small" onClick={() => app.placement.addColumn()}>
        <Plus aria-hidden="true" /> Column
      </button>
      <button className="primary small" onClick={() => app.state.overlays.setEditingLayout(false)}>
        <Check aria-hidden="true" /> Done
      </button>
    </div>
  );
}

/** The columns of panels, and the folded column open as a sheet. */
export function Workspace({ app, view }: WorkspaceProps) {
  const { layout } = app.state;
  const { editingLayout } = app.state.overlays;
  const { sidebarButton } = app.state.fold;
  const { findPanel } = app.panels;
  const { columns, fold, sheetColumn, openSheet, sheetPanel, shownPanels, closeSheet } = view;
  return (
    <main
      className={`workspace${editingLayout ? " editing-layout" : ""}`}
      // Choosing a session ends the sidebar sheet's job; picking an environment only filters the sessions beside it.
      onClick={(event) => openSheet?.kind === "nav" && (event.target as HTMLElement).closest("[data-sheet] .session-row-main") && closeSheet()}
    >
      <Columns
        initial={layout.shape.arrangement === null && columns.length === 3 ? [0.2, 0.55, 0.25] : undefined}
        columns={columns}
        led={app.state.fold.led}
        editing={editingLayout}
        away={fold.folded}
        sheet={sheetColumn}
        windows={Object.keys(layout.detached).flatMap((id) => {
          const spec = findPanel(id);
          return spec ? [{ id, title: spec.title }] : [];
        })}
        onDrop={app.placement.dropInEditor}
        onDock={layout.dock}
        onRemoveColumn={(column) => app.placement.removeColumn(column, (id) => shownPanels.has(id))}
      />
      {sheetColumn && (
        <>
          <SheetScrim onClose={closeSheet} />
          <SheetBehaviour onClose={closeSheet} returnFocus={openSheet?.kind === "nav" ? sidebarButton : undefined} id={openSheet?.kind === "nav" ? "nav" : sheetPanel?.id} />
        </>
      )}
    </main>
  );
}
