// What ties the window's handlers to the things that call them from outside the panels: the
// command palette, the keyboard shortcuts, requests to open a file, and the panel windows.

import { useEffect, useRef } from "react";

import { appCommands } from "../../commands/appCommands";
import { useRegisterCommands } from "../../commands/CommandPalette";
import { onOpenRequest, setOpenAtSession } from "../../files/openAt.ts";
import { modCommandEntries } from "../../mods/modCommands";
import { approvalCounts } from "../../sessions/approvals";
import { modEnabled, type AppSettings } from "../../settings/settings";
import { isCapturing, PANEL_SHORTCUTS, triggers, type ShortcutId } from "../../settings/shortcuts";
import { useSpeech } from "../../sessions/useSpeech";
import { anyModalOpen } from "../../tour/tourSteps";
import { goToApprovals, openPanel, toggleShortcutPanel, useDetachedWindows } from "../layout/panelWindows";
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
    const actions: ShortcutId[] = ["session.next", "session.previous", ...Object.values(PANEL_SHORTCUTS)];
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

/** What the Approvals shortcut says when nothing is waiting, so the key is never silently dropped. */
export const NOTHING_TO_APPROVE = { title: "No approvals waiting", body: "Requests that need your yes or no show in the Approvals panel when they arrive." };

/** Goes to the approvals waiting, or says in a short toast that none is. */
const approvalsRunner = (inputs: WiringInputs) => () => {
  const { state } = inputs;
  if (goToApprovals(state.layout, inputs.panels)(approvalCounts(state.data.approvals, state.store.sessions).waiting)) return;
  state.failures.setFailureToasts((all) => [
    ...all.filter((toast) => toast.id !== "approvals:none").slice(-3),
    { id: "approvals:none", tone: "info", durationMs: 4000, ...NOTHING_TO_APPROVE },
  ]);
};

/**
 * What a workspace shortcut does: step through the sessions, go to the approvals waiting, or show
 * or hide its panel.
 */
const shortcutRunner = (inputs: WiringInputs) => (id: ShortcutId) => {
  if (id === "session.next") cycleSession(inputs)(1);
  else if (id === "session.previous") cycleSession(inputs)(-1);
  else if (id === "panel.approvals.focus") approvalsRunner(inputs)();
  else {
    const panel = Object.entries(PANEL_SHORTCUTS).find(([, action]) => action === id)?.[0];
    if (panel) toggleShortcutPanel(inputs.state.layout, inputs.panels)(panel);
  }
};

/** Registers the palette's commands and the window's listeners, with this render's handlers. */
export function useWorkspaceWiring(inputs: WiringInputs): void {
  const { state, panels } = inputs;
  const { isDetached, layout, data } = state;
  const { settings } = state.settingsModel;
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
