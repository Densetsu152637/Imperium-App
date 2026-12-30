// Settings → Panels: export the layout that applies here as a preset file, import one (after the
// user confirms), keep or drop an environment's own layout, and reset the layout to the default.

import { makePreset, missingMods, parsePreset, presetFileName, presetText } from "../../layout/presets";
import { clearOverride, DEFAULT_CLOSED, DEFAULT_SHAPE, editShape, saveOverride } from "../../layout/shapes";
import { resetLayout } from "../../layout/state";
import { saveTextFile } from "../../sessions/exportSession";
import { errorMessage } from "../../shared/errorMessage.ts";
import type { LayoutModel } from "./useLayoutModel";

/** What the preset actions work with. */
export type PresetCtx = {
  layout: LayoutModel;
  envId: string | null;
  /** The selected environment's name, when there is one. */
  environmentName: string | null;
  /** The ids of the mods installed, which a preset's panels may need. */
  installedMods: string[];
};

/** *Export layout preset*: the layout that applies here, as a JSON file through the save dialog. */
const exportPreset = ({ layout, environmentName, installedMods }: PresetCtx) => () => {
  const preset = makePreset(layout.shape, layout.projectLayout && environmentName ? `${environmentName} layout` : "Layout", installedMods);
  saveTextFile(presetFileName(preset), presetText(preset)).then(
    (saved) => saved && layout.setPresetNotice({ kind: "ok", text: `Saved “${preset.name}”.` }),
    (error: unknown) => layout.setPresetNotice({ kind: "error", text: `Could not save the preset: ${errorMessage(error)}` }),
  );
};

/** *Import layout preset*: a valid file waits for the user's confirmation; an invalid one is refused with a reason. */
const importPreset = ({ layout }: PresetCtx) => (text: string) => {
  const result = parsePreset(text);
  if (!result.ok) {
    layout.setPendingPreset(null);
    layout.setPresetNotice({ kind: "error", text: result.error });
    return;
  }
  layout.setPresetNotice(null);
  layout.setPendingPreset(result.preset);
};

/** The confirmed preset replaces the layout that applies here (the environment's own when it has one). */
const applyPendingPreset = ({ layout, installedMods }: PresetCtx) => () => {
  const preset = layout.pendingPreset;
  if (!preset) return;
  layout.setPendingPreset(null);
  layout.setShapes((all) => editShape(all, layout.envIdRef.current, preset.shape));
  const missing = missingMods(preset, installedMods);
  layout.setPresetNotice({
    kind: "ok",
    text:
      `Applied “${preset.name}”.` +
      (missing.length > 0 ? ` Its panels from ${missing.join(", ")} appear once ${missing.length === 1 ? "that mod is" : "those mods are"} installed and enabled.` : ""),
  });
};

/** Keeps the layout that applies here as the selected environment's own. */
export const saveProjectLayout = (layout: LayoutModel) => () => layout.setShapes((all) => saveOverride(all, layout.envIdRef.current));

/** Drops the selected environment's own layout, so the global one applies. */
export const dropProjectLayout = (layout: LayoutModel) => () => layout.setShapes((all) => clearOverride(all, layout.envIdRef.current));

/** The layout that applies here goes back to the default (the global one, or this environment's own), and the window reloads. */
export const resetAppliedLayout = ({ layout, envId }: Pick<PresetCtx, "layout" | "envId">) => () => {
  const next = editShape(layout.shapes, envId, { ...DEFAULT_SHAPE, hidden: [...DEFAULT_CLOSED] });
  resetLayout({ arrangement: next.global.arrangement, hidden: next.global.hidden, modules: next.global.modules, overrides: next.overrides });
  window.location.reload();
};

/** What Settings → Panels shows and offers about the layout that applies here. */
export const layoutControls = (ctx: PresetCtx) => {
  const { layout, environmentName, installedMods } = ctx;
  const { projectLayout, pendingPreset } = layout;
  return {
    environment: environmentName,
    projectLayout,
    notice: layout.presetNotice,
    pending: pendingPreset && {
      name: pendingPreset.name,
      replaces: projectLayout && environmentName ? `${environmentName}'s project layout` : "the global layout",
      missingMods: missingMods(pendingPreset, installedMods),
    },
    onConfirmImport: applyPendingPreset(ctx),
    onCancelImport: () => layout.setPendingPreset(null),
    onSaveProjectLayout: saveProjectLayout(layout),
    onUseGlobalLayout: dropProjectLayout(layout),
    onExport: exportPreset(ctx),
    onImport: importPreset(ctx),
  };
};
