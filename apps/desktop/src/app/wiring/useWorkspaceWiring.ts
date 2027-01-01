// What ties the window's handlers to the things that call them from outside the panels: the
// command palette, the keyboard shortcuts, requests to open a file, and the panel windows.

import { useEffect, useRef } from "react";

import { appCommands } from "../../commands/appCommands";
import { useRegisterCommands } from "../../commands/CommandPalette";
import { onOpenRequest, setOpenAtSession } from "../../files/openAt.ts";
import { modCommandEntries } from "../../mods/modCommands";
import { approvalCounts } from "../../sessions/approvals";
import { modEnabled, type AppSettings } from "../../settings/settings";
import { appScaleStep, isCapturing, stepUiScale, triggers, type ShortcutId } from "../../settings/shortcuts";
import { useSpeech } from "../../sessions/useSpeech";
import { anyModalOpen } from "../../tour/tourSteps";
import { goToApprovals, openPanel, useDetachedWindows } from "../layout/panelWindows";
import { appCommandContext, cycleSession, type CommandCtx } from "./appCommandContext";

/** What the wiring takes: the command context without the handler it makes itself. */
export type WiringInputs = Omit<CommandCtx, "openPanel" | "goToApprovals">;

/**
 * `openAt` and `openDiff` (files/openAt.ts) show the Files or the Review panel, which then takes the
 * request; one made with no session open is dropped, not kept for the next one. The panel's stack
 * makes room for it (layout/led.ts), and in a window too narrow for the panel's column the panel
 * opens as a sheet (a sheet for a column that is shown is dropped by App).
 */
function useFileRequests(isDetached: boolean, hasSession: boolean, showPanel: (id: string) => void): void {
  const openRequested = useRef(showPanel);
  openRequested.current = showPanel;
  useEffect(() => {
    if (isDetached) return;
    let frame = 0;
    const stop = onOpenRequest((id) => {
      openRequested.current(id);
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        const panel = document.getElementById(`panel-body-${id}`)?.closest(".rail .panel");
        panel?.scrollIntoView({ block: "nearest", inline: "nearest" });
      });
    });
    return () => {
      cancelAnimationFrame(frame);
      stop();
    };
  }, [isDetached]);
  useEffect(() => {
    if (!isDetached) setOpenAtSession(hasSession);
  }, [isDetached, hasSession]);
}

/**
 * The rebindable shortcuts for switching sessions and showing panels, in the main window (the
 * palette and Settings shortcuts are handled where they open). The handler is kept current in a
 * ref, so the listener is added once.
 */
function useWorkspaceShortcuts(isDetached: boolean, shortcuts: AppSettings["shortcuts"], run: (id: ShortcutId) => void): void {
  const shortcutRun = useRef<(id: ShortcutId) => void>(() => undefined);
  shortcutRun.current = run;
  useEffect(() => {
    if (isDetached) return;
    const actions: ShortcutId[] = ["session.next", "session.previous"];
    const onKey = (event: KeyboardEvent) => {
      if (event.repeat || isCapturing() || event.defaultPrevented || anyModalOpen()) return;
      const id = actions.find((action) => triggers(event, shortcuts, action));
      if (!id) return;
      event.preventDefault();
      shortcutRun.current(id);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [isDetached, shortcuts]);
}

/** App-wide scale keys run in both the main and detached windows and prevent browser zoom. */
function useScaleShortcuts(changeSettings: WiringInputs["state"]["settingsModel"]["changeSettings"]): void {
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.repeat || event.defaultPrevented || isCapturing()) return;
      const direction = appScaleStep(event);
      if (direction === null) return;
      event.preventDefault();
      event.stopPropagation();
      changeSettings((current) => ({ ...current, uiScale: stepUiScale(current.uiScale, direction) }));
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [changeSettings]);
}

/** What a workspace shortcut does: step through the sessions. */
const shortcutRunner = (inputs: WiringInputs) => (id: ShortcutId) => {
  if (id === "session.next") cycleSession(inputs)(1);
  else if (id === "session.previous") cycleSession(inputs)(-1);
};

/** Goes to the first approval waiting, or reports that none is waiting. */
const approvalsRunner = (inputs: WiringInputs) => () => {
  const { state } = inputs;
  if (goToApprovals(state.layout, inputs.panels)(approvalCounts(state.data.approvals, state.store.sessions).waiting)) return;
  state.failures.setFailureToasts((all) => [
    ...all.filter((toast) => toast.id !== "approvals:none").slice(-3),
    { id: "approvals:none", tone: "info", durationMs: 4000, title: "No approvals waiting", body: "Requests that need your yes or no show in the Approvals panel when they arrive." },
  ]);
};

/** Registers the palette's commands and the window's listeners, with this render's handlers. */
export function useWorkspaceWiring(inputs: WiringInputs): void {
  const { state, panels } = inputs;
  const { isDetached, layout, data } = state;
  const { settings } = state.settingsModel;
  useScaleShortcuts(state.settingsModel.changeSettings);
  // Mods' own palette commands, while the mod is on and running.
  useRegisterCommands("mods", () => modCommandEntries(data.mods?.mods ?? [], (mod) => modEnabled(settings, mod)));
  const showPanel = openPanel(layout, panels);
  useFileRequests(isDetached, Boolean(state.store.selected), (id) => {
    showPanel(id);
    state.fold.setLed(id);
    if (!layout.detached[id]) state.fold.setSheet({ kind: "panel", id });
  });
  // The command palette's commands, run with the handlers the panels use.
  useRegisterCommands("app", () => appCommands(appCommandContext({ ...inputs, openPanel: showPanel, goToApprovals: approvalsRunner(inputs) })));
  useWorkspaceShortcuts(isDetached, settings.shortcuts, shortcutRunner(inputs));
  useSpeech(state.client, state.store.selected, isDetached, settings.shortcuts);
  useDetachedWindows(isDetached, layout, panels, data.mods);
}
