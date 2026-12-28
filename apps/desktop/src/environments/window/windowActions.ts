// What the environment window does: the daemon calls (folders, Memory.md, save, delete) and the
// rules for saving and closing with unsaved edits.

import type { DaemonClient } from "@imperium/client";
import type { EnvironmentDeletePreviewResult, EnvironmentInfo, PermissionSet } from "@imperium/protocol";

import { callGated, wideningCaller } from "../../daemon/userCall.ts";
import { pickFolder } from "../../daemon/connection.ts";
import { isRemote, runtimeOf } from "../../panels/EnvironmentRuntimeFields.tsx";
import {
  closeAction,
  environmentDirty,
  footerSaveBlocked,
  saveTarget,
  sessionsChanged,
  sessionsRecord,
  worktreeDirDraft,
} from "../environmentSections.ts";
import { sameFolder } from "../projectIcons.tsx";
import { discardThen, type Confirm } from "./drafts.ts";
import { message, type WindowProps, type WindowState } from "./windowState.ts";

/** The window's actions. */
export interface WindowActions {
  addFolder: (typed?: string) => Promise<void>;
  removeFolder: (folder: string) => Promise<void>;
  openWorking: (target: "folder" | "memory") => Promise<void>;
  /** What deleting the environment would remove and keep. */
  previewDelete: () => Promise<EnvironmentDeletePreviewResult | null>;
  remove: (choices: { preview: string; keep: string[]; force: string[] }) => Promise<void>;
  /** Saves; with `stay`, the window of an existing environment stays open. */
  saveEnvironment: (stay?: boolean) => void;
  saveNow: () => void;
  /** Esc, the backdrop, the X and Cancel: unsaved edits ask first; asking again discards them. */
  requestClose: (fromKey?: boolean) => void;
}

/** Runs a daemon call, showing its error in the window. */
function makeAttempt({ client, setBusy, setError }: WindowState) {
  return async <T,>(work: (client: DaemonClient) => Promise<T>): Promise<T | null> => {
    if (!client) {
      setError("Imperium Core is not connected.");
      return null;
    }
    setBusy(true);
    setError(null);
    try {
      return await work(client);
    } catch (failure) {
      setError(message(failure));
      return null;
    } finally {
      setBusy(false);
    }
  };
}

type Attempt = ReturnType<typeof makeAttempt>;

/** The folders of the environment (typed in for a remote runtime), and Memory.md and the working folder. */
function folderActions(w: WindowState, props: WindowProps, attempt: Attempt) {
  const { environment, setNewFolders, setWorking } = w;
  const addFolder = async (typed?: string) => {
    const folder =
      typed ?? (await pickFolder(environment ? `Add folder to ${environment.name}` : "Add folder to the new environment"));
    if (!folder) return;
    if (!environment) {
      setNewFolders((all) => (all.some((known) => sameFolder(known, folder)) ? all : [...all, folder]));
      return;
    }
    const env = await attempt((c) =>
      callGated<EnvironmentInfo>(c, "environments.add_folder", {
        id: environment.id,
        folder,
      }),
    );
    if (env) props.onSaved(env);
  };

  const removeFolder = async (folder: string) => {
    if (!environment) {
      setNewFolders((all) => all.filter((known) => known !== folder));
      return;
    }
    const env = await attempt((c) =>
      callGated<EnvironmentInfo>(c, "environments.remove_folder", {
        id: environment.id,
        folder,
      }),
    );
    if (env) props.onSaved(env);
  };

  /** Opens the working folder or Memory.md with the computer's own programs. */
  const openWorking = async (target: "folder" | "memory") => {
    if (!environment) return;
    const done = await attempt((c) => c.call("workspaces.open", { environment_id: environment.id, target }));
    if (done !== null && target === "memory") setWorking((current) => current && { ...current, memory_exists: true });
  };
  return { addFolder, removeFolder, openWorking };
}

/** The set as saved: rules without a tool name are dropped. */
const cleaned = (set: PermissionSet): PermissionSet => ({
  grants: set.grants,
  rules: set.rules.filter((rule) => rule.tool.trim()),
});

/** The request that creates or updates the environment: only what changed is sent on an update. */
function saveRequest(client: DaemonClient, w: WindowState, chosen: ReturnType<typeof runtimeOf>, trimmed: string) {
  const { environment, choice, newFolders, projectWorktrees, worktreeDir, sessions, runtime, pet, permissions, runtimeChanged, permissionsChanged } = w;
  return !environment
    ? wideningCaller(client).call<EnvironmentInfo>("environments.create", {
        name: trimmed,
        icon: choice.icon,
        color: choice.color,
        folders: newFolders,
        runtime: chosen,
        project_worktrees: projectWorktrees,
        ...(worktreeDir.trim() && !isRemote(runtime) ? { worktree_dir: worktreeDir.trim() } : {}),
        ...(pet ? { pet } : {}),
        ...(sessionsChanged(null, sessions) ? { sessions: sessionsRecord(sessions) } : {}),
        permissions: cleaned(permissions),
      })
    : wideningCaller(client).call<EnvironmentInfo>("environments.update", {
        id: environment.id,
        name: trimmed,
        icon: choice.icon,
        color: choice.color,
        ...(runtimeChanged ? { runtime: chosen } : {}),
        ...(projectWorktrees !== (environment.project_worktrees ?? true)
          ? { project_worktrees: projectWorktrees }
          : {}),
        ...(worktreeDirDraft(environment.worktree_dir, worktreeDir, isRemote(runtime)).changed
          ? { worktree_dir: worktreeDir.trim() }
          : {}),
        ...(pet !== (environment.pet ?? "") ? { pet } : {}),
        ...(sessionsChanged(environment.sessions, sessions) ? { sessions: sessionsRecord(sessions) } : {}),
        ...(permissionsChanged ? { permissions: cleaned(permissions) } : {}),
      });
}

/** Saving and deleting the environment, and Ctrl+S. */
function saveActions(w: WindowState, props: WindowProps, attempt: Attempt) {
  const { environment, name, busy, client, agentForm, agentsRef, setSection, setError, nameInput } = w;
  const save = async (stay: boolean) => {
    const trimmed = name.trim();
    if (!trimmed) {
      setSection("general");
      setError("An environment needs a name.");
      nameInput.current?.focus();
      return;
    }
    const chosen = runtimeOf(w.runtime);
    if (typeof chosen === "string") {
      setSection("folders");
      setError(chosen);
      return;
    }
    const env = await attempt((c) => saveRequest(c, w, chosen, trimmed));
    if (env) {
      props.onSaved(env);
      // A new environment closes: staying would offer to create it again.
      if (!stay || !environment) return props.onClose();
      w.setName(trimmed);
      w.setInitialChoice(w.choice);
    }
  };

  const previewDelete = async () => {
    if (!environment) return null;
    return attempt((c) =>
      callGated<EnvironmentDeletePreviewResult>(c, "environments.delete_preview", { id: environment.id }),
    );
  };

  const remove = async (choices: { preview: string; keep: string[]; force: string[] }) => {
    if (!environment) return;
    const done = await attempt((c) => callGated(c, "environments.delete", { id: environment.id, ...choices }));
    if (done !== null) {
      props.onDeleted(environment.id);
      props.onClose();
    }
  };

  /** Saves the environment, when it can be saved now. */
  const saveEnvironment = (stay?: boolean) => {
    // The footer's button passes its click event, which is not `true`.
    if (!busy && client && name.trim() && !footerSaveBlocked(agentForm.dirty || Object.values(w.drafts).some(Boolean))) void save(stay === true);
  };

  /** Ctrl+S: the agent form while it holds changes, else the environment. */
  const saveNow = () => {
    if (busy || !client) return;
    if (saveTarget(agentForm.open, agentForm.dirty) === "agent") agentsRef.current?.save();
    else saveEnvironment(true);
  };
  return { remove, previewDelete, saveEnvironment, saveNow };
}

/** Whether closing the window would lose anything typed or chosen. */
function unsavedIn(w: WindowState): boolean {
  const { environment, creating, name, choice, initialChoice, pet, projectWorktrees, worktreeDir, sessions, runtime, runtimeChanged, newFolders, permissionsChanged, agentForm, drafts } = w;
  return environmentDirty({
    name: name !== (environment?.name ?? ""),
    icon: choice.icon !== initialChoice.icon || choice.color !== initialChoice.color,
    pet: pet !== (environment?.pet ?? ""),
    worktrees:
      projectWorktrees !== (environment?.project_worktrees ?? true) ||
      worktreeDirDraft(environment?.worktree_dir, worktreeDir, isRemote(runtime)).changed,
    runtime: runtimeChanged || (creating && runtime.kind !== "local"),
    folders: creating && newFolders.length > 0,
    permissions: permissionsChanged,
    sessions: sessionsChanged(environment?.sessions, sessions),
    agent: agentForm.dirty,
    drafts: Object.values(drafts).some(Boolean),
  });
}

/** Opens a chat from the window, which closes it: asked like any other way out. */
export function openSession(w: WindowState, props: WindowProps, confirm: Confirm, sessionId: string): void {
  discardThen(unsavedIn(w), confirm, () => {
    props.onOpenSession?.(sessionId);
    props.onClose();
  });
}

/** Leaves the window for Settings, asked like any other way out. */
export function openSettings(w: WindowState, props: WindowProps, confirm: Confirm): void {
  discardThen(unsavedIn(w), confirm, () => {
    props.onClose();
    props.onOpenSettings?.();
  });
}

/** What Esc, the backdrop, the X and Cancel do. */
function closeActions(w: WindowState, props: WindowProps) {
  const { discarding, setDiscarding } = w;
  const unsaved = unsavedIn(w);
  return (fromKey = false) => {
    const action = closeAction(unsaved, discarding, fromKey);
    if (action === "confirm") setDiscarding(true);
    else if (action === "dismiss") setDiscarding(false);
    else props.onClose();
  };
}

/** Every action the window's parts call. */
export function windowActions(w: WindowState, props: WindowProps): WindowActions {
  const attempt = makeAttempt(w);
  return {
    ...folderActions(w, props, attempt),
    ...saveActions(w, props, attempt),
    requestClose: closeActions(w, props),
  };
}
