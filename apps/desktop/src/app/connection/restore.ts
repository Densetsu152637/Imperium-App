// What a new connection loads before the window counts as connected: the models, the running
// sessions with their histories, the mods, the approvals and the environments.

import type {
  ApprovalListResult,
  BudgetsResult,
  EnvironmentInfo,
  EnvironmentListResult,
  LocalModelListResult,
  ModListResult,
  ModelListResult,
  SessionEventParams,
  SessionListResult,
  SessionSubscribeResult,
} from "@imperium/protocol";
import { applyEvent, newSession, type DaemonClient, type SessionState } from "@imperium/client";

import { sameFolder } from "../../environments/projectIcons";
import { getLayout } from "../../layout/state";
import { setModelAliases } from "../../models/modelNames";
import { environmentOf } from "../../panels/NavigationPanels";
import { loadSettings } from "../../settings/settings";
import { migrateProjects, sessionOptions, type MigrationRef } from "../migrateProjects";
import type { ConnectionSinks } from "./sinks";

/** A restored session: its id and its state rebuilt from the daemon's history. */
export type Restored = readonly (readonly [string, SessionState])[];

/** Session events that arrive while sessions are being restored wait here, then apply in order. */
export type EventBuffer = { push: (params: SessionEventParams) => void; flush: () => void };

/** Makes the buffer a connection holds its early session events in; after `flush`, events apply at once. */
export function eventBuffer(apply: (params: SessionEventParams) => void): EventBuffer {
  let pending: SessionEventParams[] | null = [];
  return {
    push: (params) => {
      if (pending) pending.push(params);
      else apply(params);
    },
    flush: () => {
      const queued = pending ?? [];
      pending = null;
      queued.forEach(apply);
    },
  };
}

/** Subscribes to every running session and rebuilds each from its history. */
async function restoreSessions(client: DaemonClient): Promise<Restored> {
  const { sessions: running } = await client.call<SessionListResult>("session.list");
  return Promise.all(
    running.map(async (summary, index) => {
      const { history } = await client.call<SessionSubscribeResult>("session.subscribe", { session_id: summary.session_id });
      // Restored sessions keep the daemon's order (later ones first) until they change here.
      return [summary.session_id, history.reduce((state, event) => applyEvent(state, event, Date.now(), sessionOptions), newSession(summary, index))] as const;
    }),
  );
}

/**
 * Loads the models, the sessions, the mods and the approvals into the window, then lets the held
 * session events through. Returns the restored sessions.
 */
export async function loadDaemonState(
  client: DaemonClient,
  sinks: ConnectionSinks,
  knownRef: { current: Set<string> },
  live: () => boolean,
  events: EventBuffer,
): Promise<Restored> {
  // The models first, so notices in restored histories name models by their aliases.
  const table = await client.call<ModelListResult>("models.list");
  const local = await client.call<LocalModelListResult>("models.local");
  if (!live()) return [];
  setModelAliases(table.models, local.models);
  const restored = await restoreSessions(client);
  if (!live()) return [];
  knownRef.current = new Set(restored.map(([id]) => id));
  sinks.setSessions(Object.fromEntries(restored));
  sinks.setModelTable(table);
  sinks.setLocalModels(local);
  const mods = await client.call<ModListResult>("mods.list");
  const { approvals } = await client.call<ApprovalListResult>("approvals.list");
  if (!live()) return [];
  sinks.setMods(mods);
  sinks.setApprovals(approvals);
  // Older daemons have no budgets.
  client
    .call<BudgetsResult>("budgets.get", {})
    .then((result) => live() && sinks.setBudgets(result))
    .catch(() => {});
  events.flush();
  return restored;
}

/**
 * The environment to select after connecting: the selected one if it still exists; else the one
 * the saved project folder became, the first restored session's, or the first there is.
 */
const environmentToSelect = (selected: string | null, envs: EnvironmentInfo[], restored: Restored): string | null => {
  if (selected && envs.some((env) => env.id === selected)) return selected;
  const layout = getLayout();
  const byFolder = (folder: string | null | undefined) =>
    folder ? envs.find((env) => env.folders[0] && sameFolder(env.folders[0], folder))?.id : undefined;
  const firstSession = restored[0]?.[1];
  return (
    (loadSettings().restoreSession ? byFolder(layout.project) : undefined) ??
    (firstSession ? environmentOf(firstSession, envs)?.id : undefined) ??
    envs[0]?.id ??
    null
  );
};

/** The environments of this daemon, with the folders opened here before environments migrated the first time. */
export const listEnvironments = (client: DaemonClient, sinks: ConnectionSinks, migrationRef: MigrationRef, remote = false): Promise<EnvironmentInfo[]> =>
  remote ? client.call<EnvironmentListResult>("environments.list").then(({ environments }) => environments) : migrateProjects(client, sinks.folderIconsRef.current, migrationRef);

/** Puts the environments in the window and selects one; asks which of them can start on worktrees. */
export function showEnvironments(client: DaemonClient, sinks: ConnectionSinks, envs: EnvironmentInfo[], restored: Restored, live: () => boolean): void {
  sinks.setEnvironments(envs);
  // Which environments can start on worktrees; older daemons do not say.
  client
    .call<EnvironmentListResult>("environments.list")
    .then((listing) => live() && sinks.setGitEnvironments(listing.git ?? []))
    .catch(() => {});
  sinks.setEnvId((selected) => environmentToSelect(selected, envs, restored));
}
