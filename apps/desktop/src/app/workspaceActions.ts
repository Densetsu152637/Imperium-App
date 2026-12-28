// What the window does besides acting on a session: answer an approval, reload the models and the
// mods, and change which environment is selected.

import type { EnvironmentInfo, LocalModelListResult, ModListResult, ModelListResult } from "@imperium/protocol";

import { isAttachedDaemon, wideningCaller } from "../daemon/userCall";
import type { EnvironmentActions } from "../panels/NavigationPanels";
import type { AppState } from "./useAppState";

/** The part of the window's state these actions read and write. */
export type WorkspaceCtx = Pick<AppState, "client" | "data" | "envs" | "overlays" | "failures" | "setProjectOpen">;

/** The actions, bound to this render's state. */
export type WorkspaceActions = ReturnType<typeof workspaceActions>;

/** Approving is the user's own call: a desktop daemon answers it only on the app's own connection, a server on this one. */
const respondToApproval = ({ client, data, failures }: WorkspaceCtx) => (id: number, approve: boolean) => {
  if (!client) return;
  wideningCaller(client)
    .call<{ found: boolean }>("approvals.respond", { id, approve })
    // Another daemon's list may hold a request with the same number.
    .then((result) => {
      if (result?.found === false) failures.fail("Could not answer the approval")(new Error("It was already answered or has expired."));
    })
    .then(() => data.setApprovals((all) => (isAttachedDaemon(client) ? all.filter((a) => a.id !== id) : all)), failures.fail("Could not answer the approval"));
};

/** Drops a withdrawn request from the list; nothing is sent to the daemon, which no longer has it. */
const dismissApproval = ({ data }: WorkspaceCtx) => (id: number) => {
  data.setApprovals((all) => all.filter((a) => a.id !== id));
};

const refreshLocalModels = ({ client, data, failures }: WorkspaceCtx) => () => {
  client?.call<LocalModelListResult>("models.local").then(data.setLocalModels, failures.fail("Could not load the local models"));
};

/** Reloads the model table only. */
const refreshModelTable = ({ client, data, failures }: WorkspaceCtx) => () => {
  client?.call<ModelListResult>("models.list").then(data.setModelTable, failures.fail("Could not load the models"));
};

const refreshModels = (ctx: WorkspaceCtx) => () => {
  refreshModelTable(ctx)();
  refreshLocalModels(ctx)();
};

const reloadMods = ({ client, data, failures }: WorkspaceCtx) => () =>
  client?.call<ModListResult>("mods.list").then(data.setMods, failures.fail("Could not reload the mods"));

/** Puts a changed environment in the list (the daemon's notice may arrive later). */
const replaceEnvironment = ({ envs }: WorkspaceCtx) => (env: EnvironmentInfo) =>
  envs.setEnvironments((all) => (all.some((e) => e.id === env.id) ? all.map((e) => (e.id === env.id ? env : e)) : [...all, env]));

/** What an environment's row offers: edit, pin, delete. */
const environmentActions = (ctx: WorkspaceCtx): EnvironmentActions => ({
  onEdit: (id) => ctx.overlays.setEnvWindow({ id }),
  onSetPinned: (env, pinned) => {
    ctx.client
      ?.call<EnvironmentInfo>("environments.update", { id: env.id, pinned })
      .then(replaceEnvironment(ctx), ctx.failures.fail("Could not pin the environment"));
  },
  onDelete: (id) => ctx.overlays.setEnvWindow({ id, confirmDelete: true }),
});

/** Selects an environment (new sessions start there) and opens its project. */
const showEnvironment = ({ envs, setProjectOpen }: WorkspaceCtx) => (id: string) => {
  envs.setEnvId(id);
  setProjectOpen(id, true);
};

/** Binds the window's own actions to this render's state. */
export function workspaceActions(ctx: WorkspaceCtx) {
  return {
    respondToApproval: respondToApproval(ctx),
    dismissApproval: dismissApproval(ctx),
    refreshModelTable: refreshModelTable(ctx),
    refreshModels: refreshModels(ctx),
    reloadMods: reloadMods(ctx),
    replaceEnvironment: replaceEnvironment(ctx),
    envActions: environmentActions(ctx),
    showEnvironment: showEnvironment(ctx),
  };
}
