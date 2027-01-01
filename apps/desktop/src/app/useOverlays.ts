// What lies over the workspace: the windows and modes useWindows holds, the model picker and
// browser, and the session a delete or a move is being asked about.

import { useState } from "react";

import type { DaemonClient } from "@imperium/client";

import type { SharingKind } from "../sessions/sharing";
import type { MoveAsk } from "../sessions/moveSession";
import type { AppSettings } from "../settings/settings";
import { useWindows } from "../shared/useWindows";

/** Which windows, dialogs and modes are open, and how to open or close each. */
export type Overlays = ReturnType<typeof useOverlays>;

/** Holds the open state of everything drawn over the workspace. */
export function useOverlays(isDetached: boolean, shortcuts: AppSettings["shortcuts"]) {
  // The session a "Delete…" is waiting on the user's confirmation for.
  const [deleting, setDeleting] = useState<string | null>(null);
  // The session a move to another project is being asked about.
  const [moving, setMoving] = useState<MoveAsk | null>(null);
  // The share, import or fork dialog a session's menu asked for.
  const [sharing, setSharing] = useState<{ client: DaemonClient; sessionId: string; kind: SharingKind } | null>(null);
  const windows = useWindows(isDetached, shortcuts);
  // The Imperium Cloud model picker (opened from the Models panel).
  const [cloudPicker, setCloudPicker] = useState(false);
  // The model browser (models/browser/ModelBrowser.tsx), opened from the titlebar.
  const [showModelBrowser, setShowModelBrowser] = useState(false);
  // A focused inventory opened from one of the titlebar's installed-item controls.
  const [installedModal, setInstalledModal] = useState<"skills" | "plugins" | "mods" | null>(null);
  // Whether the model dialog shows its Local models page (the titlebar button's pressed state).
  const [localPageOpen, setLocalPageOpen] = useState(false);
  /**
   * Opens the model configuration dialog on its Local models page (the folders, the models found,
   * downloads and the runtime): what the Local models panel used to show.
   */
  const openLocalModels = () => windows.setModelDialog({ tab: "local" });
  return {
    ...windows,
    deleting,
    setDeleting,
    moving,
    setMoving,
    sharing,
    setSharing,
    cloudPicker,
    setCloudPicker,
    showModelBrowser,
    setShowModelBrowser,
    installedModal,
    setInstalledModal,
    localPageOpen,
    setLocalPageOpen,
    openLocalModels,
  };
}
