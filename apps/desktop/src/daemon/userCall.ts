// The daemon calls it answers only to a process of the user's own on its local socket (pairing,
// the API, connectors, plugin secrets, runtime downloads and the choice of llama-server, a
// model's saved `extra_args`, approvals and permission answers, permission modes and rules, the
// Worktrees panel's `worktrees.*` calls, `config.set` of the user-only keys, and the `GATED_METHODS`
// below; docs/05-tools-and-isolation.md): the webview's own
// connection is the loopback socket with the token, which a mod's page could open too, so inside
// the desktop app these go through the app's own connection, the `runtime_user_call` command
// (src-tauri/src/runtime_call.rs), which makes only those calls. Anywhere else (a browser
// preview, a test) they are ordinary calls on the window's own connection: the daemon makes the
// ones it allows there and refuses the rest, which reach the user as `NEEDS_DESKTOP` (what to do),
// never as a raw protocol error or a missing native bridge.
//
// The app's own connection is always to the daemon on this computer's local socket. The webview
// may be attached to another (a URL and token typed in), so every call names the daemon the
// webview is attached to (its per-launch token) and the app refuses one that is not the local
// daemon: an approval by number must never answer an unrelated request on another daemon.

import { invoke, isTauri } from "@tauri-apps/api/core";
import type { McpListResult, PermissionSet, SessionSummary } from "@imperium/protocol";

import type { DaemonClient, DaemonConnection } from "@imperium/client";
import { readInventory, type InventoryPeer } from "../connectors/inventory.ts";
import { cell } from "../shared/cell.ts";

/** The Tauri command bridge, injected so a test can stand in for it. */
export type Bridge = { inside: boolean; invoke: (command: string, args: Record<string, unknown>) => Promise<unknown> };

/** The daemon client's call. */
export type Caller = { call<Result>(method: string, params?: unknown): Promise<Result> };

/** The real bridge: native inside the desktop app. */
export const appBridge = (): Bridge => ({ inside: isTauri(), invoke });

/** The daemon this window is attached to (set when it connects), named to the app on each call. */
const attached = cell<DaemonConnection | null>(null);

/** The window's own client of that daemon: outside the app the user's calls go on it. */
const attachedClient = cell<Caller | null>(null);

/** Records the daemon this window is attached to and its client; `null` when it disconnects. */
export const attachDaemon = (connection: DaemonConnection | null, client: Caller | null = null) => {
  attached.set(connection);
  attachedClient.set(client);
};

/** Whether an asynchronous action still belongs to the window's connected peer. */
export const isAttachedDaemon = (client: Caller): boolean => attachedClient.get() === client;

/** The live attached caller, updated synchronously before the connection status is rendered. */
export const attachedCaller = (): Caller | null => attachedClient.get();

/** The per-launch token of the attached daemon, which the save relay names. */
export const attachedToken = (): string | null => attached.get()?.token ?? null;

/** The URL of the daemon this window is attached to; empty when none. The terminal relay compares it with the local one. */
export const attachedUrl = (): string => attached.get()?.url ?? "";

/** What a call the window cannot make says: no daemon is attached. */
export const NOT_CONNECTED = "This window is not connected to Imperium Core. Connect first, then try again.";

/** What a call the daemon accepts only from the desktop app says when it is refused anywhere else. */
export const NEEDS_DESKTOP =
  "Open the Imperium desktop app to do this: Imperium Core accepts it only from the app on this computer, not from a browser page.";

/** The daemon's refusals of a call that is not the user's own (`-32005` forbidden, `-32013` user-only setting). */
const REFUSED_CODES = new Set([-32005, -32013]);

/**
 * Whether `error` is the daemon refusing a call because it did not come from the user's own
 * process on its local socket (imperium-core `rpc/access.rs`, `rpc/config.rs` `USER_ONLY`).
 */
export const refusedOutsideApp = (error: unknown): boolean => {
  const code = (error as { code?: unknown } | null)?.code;
  if (typeof code === "number" && REFUSED_CODES.has(code)) return true;
  const message = error instanceof Error ? error.message : String(error);
  return /only a process of your own/.test(message);
};

/** Turns the daemon's refusal of a user-only call into `NEEDS_DESKTOP`; other errors pass unchanged. */
const explainRefusal = (error: unknown): never => {
  throw refusedOutsideApp(error) ? new Error(NEEDS_DESKTOP, { cause: error }) : error;
};

/**
 * Makes `method` as the user: through the app's `runtime_user_call` command inside the app, naming
 * the daemon this window is attached to (`daemon`, by default the one `attachDaemon` recorded),
 * else directly.
 */
export async function callAsUser<Result>(
  client: Caller,
  method: string,
  params: unknown,
  bridge: Bridge = appBridge(),
  daemon: string | null = attached.get()?.token ?? null,
): Promise<Result> {
  if (!bridge.inside) return client.call<Result>(method, params).catch(explainRefusal);
  if (!daemon) {
    if (attachedClient.get() && !attached.get()) {
      throw new Error("This window is attached to another imperium-core. Desktop-local calls are unavailable.");
    }
    throw new Error(NOT_CONNECTED);
  }
  return (await bridge.invoke("runtime_user_call", { method, params, daemon })) as Result;
}

/**
 * A caller that makes each call as the user (see `callAsUser`) on the window's attached client:
 * through the app's own connection inside the app, else on that client. `bridge`, `daemon` and
 * `client` are read at each call, so a test can stand in for them.
 */
export const makeUserCaller = (
  bridge: () => Bridge = appBridge,
  daemon: () => string | null = () => attached.get()?.token ?? null,
  client: () => Caller | null = () => attachedClient.get(),
): Caller => ({
  call: async <Result,>(method: string, params: unknown = {}): Promise<Result> => {
    const native = bridge();
    const own = client();
    if (!native.inside && !own) throw new Error(NOT_CONNECTED);
    return callAsUser<Result>(own ?? { call: () => Promise.reject(new Error(NOT_CONNECTED)) }, method, params, native, daemon());
  },
});

/** The window's user caller (see `makeUserCaller`). */
export const userCaller: Caller = makeUserCaller();

/** Local desktop inventory uses its bound user connection; other peers use their public client. */
export function readConnectorInventory(client: InventoryPeer): Promise<McpListResult> {
  const connection = attached.get();
  const native = appBridge();
  return readInventory(
    client,
    connection ? { client: attachedClient.get(), token: connection.token } : null,
    native.inside ? (token) => callAsUser<McpListResult>(client, "mcp.list", {}, native, token).catch((error: unknown) => {
      // The native guard rejected an explicitly connected peer before opening the local socket.
      if (String(error).includes("this window is attached to another imperium-core")) return null;
      throw error;
    }) : undefined,
  );
}

/**
 * The connection a call goes on that a desktop daemon answers only to the user's own process and
 * a server answers to every token holder (imperium-core `rpc/access.rs` `user_only_widening`):
 * the captured `client` on a server, since the app's own connection reaches only the local
 * daemon, else `userCaller`. Use it only for calls the user makes at that moment: background
 * writes stay on `userCaller`, so they never change a shared server.
 */
export const wideningCaller = (client: Pick<DaemonClient, "call" | "daemon">): Caller =>
  client.daemon?.server === true ? client : userCaller;

/**
 * The daemon methods the app makes through `callGated`, because the daemon answers them (some only
 * in one of their forms) to the user's own process alone. `runtime_call.rs` must list each of them
 * in `METHODS`, which a test there checks against this list.
 */
export const GATED_METHODS = [
  "remote.status",
  "browser.sites_revoke",
  "notices.mark_read",
  "signing.pins",
  "signing.pin",
  "phone.devices",
  "schedules.run",
  "workflows.run",
  "schedules.list",
  "schedules.history",
  "schedules.create",
  "schedules.update",
  "schedules.enable",
  "schedules.delete",
  "schedules.approve",
  "schedules.stop",
  "schedules.kill_switch",
  "remote.enable",
  "remote.disable",
  "remote.status",
  "browser.sites_revoke",
  "signing.pins",
  "signing.pin",
  "phone.revoke",
  "cloud.sign_in_start",
  "cloud.sign_in_poll",
  "cloud.sign_out",
  "cloud.set_limits",
  "cloud.open_top_up",
  "daemon.autostart_set",
  "environments.add_folder",
  "environments.remove_folder",
  "environments.delete",
  "environments.delete_preview",
  "environments.agent_delete",
  "plugins.set_enabled",
  "plugins.update",
  "plugins.uninstall",
  "plugins.marketplace_add",
  "plugins.marketplace_remove",
  "models.download",
  "models.test",
  "models.bench",
  "models.check",
  "models.tune",
  "models.tune_cancel",
  "models.unload",
  "initiative.review",
  "session.attach",
  "session.control",
  "session.rewind",
  "session.review_hunk",
  "pull_requests.set_monitor",
  "files.roots",
  "files.read",
  "files.list",
  "files.locate",
  "files.stat",
  "files.baseline",
  "harnesses.check",
  "harnesses.source",
  "harnesses.replay",
  "voice.consent_grant",
  "runtime.whisper_install",
  "runtime.whisper_update",
  "runtime.vllm_setup",
  "runtime.vllm_remove",
  "packs.check",
  "packs.accept",
  "packs.reject",
  "voice.consent_revoke",
  "scope.list",
  "scope.read",
  "scope.pin",
  "scope.unpin",
  "harnesses.candidates",
  "harnesses.evidence",
  "harnesses.evaluate",
  "harnesses.promotions",
  "harnesses.revert",
  "harnesses.range_revoke",
] as const;

export type GatedMethod = (typeof GATED_METHODS)[number];

/** The app's refusal, sending nothing, of a window attached to another daemon than the local one. */
const attachedElsewhere = (error: unknown): boolean => /attached to another imperium-core/.test(String(error));

/**
 * `callAsUser` for a `GatedMethod`. A daemon in server mode leaves these open to its token
 * holders, and the app's own connection reaches only the local daemon: when the app says the
 * window is attached to another one, the call goes on the webview's connection, and that daemon
 * decides.
 */
export function callGated<Result>(
  client: Caller,
  method: GatedMethod,
  params: unknown,
  bridge: Bridge = appBridge(),
  daemon: string | null = attached.get()?.token ?? null,
): Promise<Result> {
  return callAsUser<Result>(client, method, params, bridge, daemon).catch((error: unknown) =>
    attachedElsewhere(error) ? client.call<Result>(method, params) : Promise.reject(error),
  );
}

/**
 * `session.attach`. A plain path (not a mention) is copied into the session's store only for the
 * user; mentions and uploaded bytes stay on the webview's connection.
 */
export const attachToSession = <Result,>(
  client: Caller,
  params: { session_id: string | null; name: string; path?: string; data?: string; mention?: boolean },
  bridge: Bridge = appBridge(),
  daemon: string | null = attached.get()?.token ?? null,
): Promise<Result> =>
  params.path !== undefined && !params.mention
    ? callGated<Result>(client, "session.attach", params, bridge, daemon)
    : client.call<Result>("session.attach", params);

/**
 * Whether an environment's own permissions allow more than the user's rules alone (a path grant
 * or an allow rule): starting a session there is the user's own call, made through `userCaller`
 * (imperium-core `rpc/sessions.rs` `widening_permissions`).
 */
export const widensRules = (permissions: PermissionSet | null | undefined): boolean =>
  !!permissions && (permissions.grants.length > 0 || permissions.rules.some((rule) => rule.action === "allow"));

/**
 * The connection a turn in a session is started or steered on (`session.send`, `session.builtin`,
 * `session.agent_resume`, `session.agent_ask`, `session.compare`, `session.merge`, `session.queue`,
 * `session.request_update`, and resuming or
 * unarchiving it): `own`, the app's (`userCaller`), when the daemon says the session reaches
 * further than a plain one (`SessionSummary.reaches_further`: a persistent or project agent's
 * session, an agent-bound one, or one in an environment whose own permissions allow more), since
 * it answers those only to the user's own process; else the webview's. The daemon's word is used
 * rather than a copy of its rule, which would miss a case such as a project agent's session.
 */
export const turnCallerFor = (
  summary: Pick<SessionSummary, "reaches_further"> | null | undefined,
  own: Caller,
  webview: Caller,
): Caller => (summary?.reaches_further ? own : webview);

/**
 * The app's other own commands (`session_erase`, `plugin_approve`, `auto_merge_enable`,
 * `browser_control`, `browser_act`) through `call`, each naming the daemon this window is attached
 * to (`daemon`, its per-launch token; empty when none): like `runtime_user_call`, the app acts only
 * on the daemon on this computer's local socket and refuses, sending nothing, a session, plugin or
 * pull request named for another.
 */
export const withAttachedDaemon =
  (call: Bridge["invoke"], daemon: () => string | null = () => attached.get()?.token ?? null): Bridge["invoke"] =>
  (command, args) =>
    call(command, { ...args, daemon: daemon() ?? "" });
