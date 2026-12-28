// The environment window's state: the drafts of everything it edits, what it read from the daemon,
// and what is derived from them. Its calls are in windowActions.ts, its sections in window/*.tsx.

import type { SessionState } from "@imperium/client";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { DaemonClient } from "@imperium/client";
import type {
  EnvironmentInfo,
  PathPreset,
  PermissionSet,
  PermissionsResult,
  PetListResult,
  WorkspacesWhereResult,
  WorktreesLocationResult,
} from "@imperium/protocol";

import { samePermissions } from "../../components/PermissionsEditor.tsx";
import { callAsUser } from "../../daemon/userCall.ts";
import type { EnvironmentAgentsHandle } from "../../panels/EnvironmentAgents.tsx";
import { draftOf, sameRuntime } from "../../panels/EnvironmentRuntimeFields.tsx";
import { searchIcons } from "../../shared/icons.ts";
import { initialSection, sessionsDraftOf, type EnvironmentSectionId } from "../environmentSections.ts";
import { environmentIcon, type ProjectIconChoice } from "../projectIcons.tsx";

/** What the window is given. */
export interface WindowProps {
  /** The environment to edit; null to create one. */
  environment: EnvironmentInfo | null;
  client: DaemonClient | null;
  /** Open with the delete confirmation showing. */
  confirmDelete?: boolean;
  /** Open on the Agents section (an agent's notice was answered). */
  section?: "agents";
  /** Open on this agent's page in the Agents section. */
  agentId?: string;
  /** A session as the app holds it, for an agent page's context list. */
  sessionOf?: (sessionId: string) => SessionState | undefined;
  /** An environment was created or changed. */
  onSaved: (env: EnvironmentInfo) => void;
  onDeleted: (id: string) => void;
  onClose: () => void;
  /** Opens Settings on the Agents pane, where the Ratio profiles switch is. */
  onOpenSettings?: () => void;
  /** Opens a session (one the user started from an agent's suggestion). */
  onOpenSession?: (sessionId: string) => void;
}

/** The text of a failure, whatever was thrown. */
export const message = (error: unknown) => (error instanceof Error ? error.message : String(error));

/** The window's state, in the order its parts are drawn. */
export function useWindowState({ environment, client, confirmDelete = false, section: opensOn, agentId }: WindowProps) {
  const creating = environment === null;
  // A new environment's default icon comes from a fresh seed, as an existing one's does from its id.
  const seed = useMemo(() => environment?.id ?? `new-${Date.now()}`, [environment?.id]);
  const [name, setName] = useState(environment?.name ?? "");
  const [choice, setChoice] = useState<ProjectIconChoice>(() =>
    environmentIcon(environment ?? { id: seed, icon: null, color: null }),
  );
  const [query, setQuery] = useState("");
  const [newFolders, setNewFolders] = useState<string[]>([]);
  const [runtime, setRuntime] = useState(() => draftOf(environment?.runtime));
  const [projectWorktrees, setProjectWorktrees] = useState(environment?.project_worktrees ?? true);
  const [worktreeDir, setWorktreeDir] = useState(environment?.worktree_dir ?? "");
  const [sessions, setSessions] = useState(() => sessionsDraftOf(environment?.sessions));
  const [inheritedWorktreePath, setInheritedWorktreePath] = useState<string | null>(null);
  const [typedFolder, setTypedFolder] = useState("");
  const [pet, setPet] = useState(environment?.pet ?? "");
  const [installedPets, setInstalledPets] = useState<{ id: string; name: string }[]>([]);
  const savedPermissions: PermissionSet = environment?.permissions ?? {
    grants: [],
    rules: [],
  };
  const [permissions, setPermissions] = useState<PermissionSet>(savedPermissions);
  const [presets, setPresets] = useState<PathPreset[]>([]);
  const [working, setWorking] = useState<WorkspacesWhereResult["environments"][number] | null>(null);
  const permissionsChanged = !samePermissions(permissions, savedPermissions);
  const runtimeChanged = !creating && !sameRuntime(environment.runtime, runtime);
  const builtin = environment?.builtin === true;
  const [section, setSection] = useState<EnvironmentSectionId>(() =>
    agentId ? "agents" : (opensOn ?? initialSection({ creating, builtin }, confirmDelete)),
  );
  const [initialChoice, setInitialChoice] = useState(choice);
  const [discarding, setDiscarding] = useState(false);
  const [agentForm, setAgentForm] = useState({ open: false, dirty: false });
  // Small drafts inside the agent page (see drafts.ts).
  const [drafts, setDrafts] = useState<Record<string, boolean>>({});
  const reportDraft = useCallback((key: string, dirty: boolean) => setDrafts((now) => (!!now[key] === dirty ? now : { ...now, [key]: dirty })), []);
  const agentsRef = useRef<EnvironmentAgentsHandle>(null);
  const [deleting, setDeleting] = useState(confirmDelete);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const nameInput = useRef<HTMLInputElement>(null);
  const folders = environment?.folders ?? newFolders;
  const icons = useMemo(() => searchIcons(query), [query]);
  return {
    environment, client, confirmDelete, creating, builtin, name, setName, choice, setChoice, initialChoice, setInitialChoice, query, setQuery,
    newFolders, setNewFolders, runtime, setRuntime, projectWorktrees, setProjectWorktrees, worktreeDir, setWorktreeDir, sessions, setSessions,
    inheritedWorktreePath, setInheritedWorktreePath, typedFolder, setTypedFolder, pet, setPet, installedPets,
    setInstalledPets, permissions, setPermissions, permissionsChanged, runtimeChanged, presets, setPresets, working,
    setWorking, section, setSection, discarding, setDiscarding, agentForm, setAgentForm, agentsRef, drafts, reportDraft, deleting,
    setDeleting, busy, setBusy, error, setError, nameInput, folders, icons, disabled: busy || !client,
  };
}

/** The window's state. */
export type WindowState = ReturnType<typeof useWindowState>;

/** What the window reads when it opens: the pets, the permission presets, the worktree location and where it works. */
export function useWindowLoads({ client, environment, confirmDelete = false, nameInput, setInstalledPets, setPresets, setInheritedWorktreePath, setWorking }: WindowState): void {
  useEffect(() => {
    let live = true;
    client
      ?.call<PetListResult>("pet.list")
      .then((list) => live && setInstalledPets(list.pets.map((p) => ({ id: p.id, name: p.display_name || p.id }))))
      .catch(() => {});
    client
      ?.call<PermissionsResult>("permissions.get", {})
      .then((result) => live && setPresets(result.presets))
      .catch(() => {});
    // Where worktrees go without this environment's override, for the override's placeholder.
    // A server does not tell it to a connection, so the placeholder there stays general.
    if (client && client.daemon?.server !== true)
      callAsUser<WorktreesLocationResult>(client, "worktrees.location", {})
        .then((result) => live && setInheritedWorktreePath(result.path))
        .catch(() => {});
    if (environment) {
      client
        ?.call<WorkspacesWhereResult>("workspaces.where", {})
        .then(
          (result) =>
            live && setWorking(result.environments.find((env) => env.environment_id === environment.id) ?? null),
        )
        .catch(() => {});
    }
    return () => {
      live = false;
    };
  }, [client, environment]);

  useEffect(() => {
    if (!confirmDelete) nameInput.current?.focus();
  }, [confirmDelete]);
}
