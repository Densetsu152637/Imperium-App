// A fake imperium-core for the browser checks: a WebSocket JSON-RPC server that answers the
// handshake and the methods the app calls while it starts, and whatever a test scripts on top
// (`files.*`, `terminal.*`). It checks nothing about access (the harness replaces the app's native
// side, so no access rule is exercised here) and refuses a method nobody registered, as the real
// daemon does. Result types come from `@imperium/protocol`, so a renamed field fails the
// typecheck instead of drifting silently.

import { readFileSync } from "node:fs";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { fileURLToPath } from "node:url";

import type {
  ApprovalListResult,
  CloudStatusResult,
  WorktreesListResult,
  WorktreesLocationResult,
  BudgetsResult,
  ModelConfigResult,
  ModelDownloadsResult,
  ResourceSnapshot,
  RuntimeStatusResult,
  RuntimeUpdateCheck,
  SessionReviewResult,
  UsageReport,
  EnvironmentInfo,
  EnvironmentListResult,
  FilesRootsResult,
  ConfigDescribeResult,
  ConfigEntry,
  EnvironmentCreateParams,
  HandshakeResult,
  HarnessInfo,
  LocalModelListResult,
  LocalSearchStatusResult,
  ModelRow,
  PermissionsResult,
  PetListResult,
  SessionControlParams,
  SessionControlResult,
  SessionCreateParams,
  SessionCreateResult,
  PermissionDecision,
  PermissionOption,
  PermissionRule,
  QueuedMessage,
  SessionEvent,
  SessionMoveParams,
  SessionMoveResult,
  SessionQueueParams,
  SessionRespondParams,
  SessionSendParams,
  ModListResult,
  ModelListResult,
  SessionListResult,
  SessionSubscribeResult,
  SessionSummary,
} from "@imperium/protocol";
import { WebSocketServer, type WebSocket } from "ws";

export const TOKEN_PREFIX = "imperium.token.";
export const METHOD_NOT_FOUND = -32601;
/** Any method before `system.handshake`, as the daemon answers it. */
export const HANDSHAKE_REQUIRED = -32002;
export const INTERNAL_ERROR = -32603;
export const INVALID_PARAMS = -32602;
/** Only a process of the user's own on the local socket may make this call. */
export const FORBIDDEN = -32005;

/**
 * The protocol version the fake daemon reports, read from the Rust crate's `PROTOCOL_VERSION`
 * when the module loads (the generated package carries types only), so a protocol bump never
 * needs an edit here.
 */
export function readProtocol(): { major: number; minor: number } {
  const source = readFileSync(fileURLToPath(new URL("../../../crates/imperium-protocol/src/lib.rs", import.meta.url)), "utf8");
  const block = source.slice(source.indexOf("pub const PROTOCOL_VERSION"));
  return { major: Number(/major:\s*(\d+)/.exec(block)?.[1]), minor: Number(/minor:\s*(\d+)/.exec(block)?.[1]) };
}

export const PROTOCOL = readProtocol();

/** What one connection has done so far. */
export type Connection = { handshaken: boolean };

/** A method handler: its parameters in, its result out; throw `RpcFailure` to answer an error. */
export type Handler = (params: unknown) => unknown | Promise<unknown>;

export class RpcFailure extends Error {
  readonly code: number;
  readonly data?: unknown;
  constructor(code: number, message: string, data?: unknown) {
    super(message);
    this.code = code;
    this.data = data;
  }
}

export function fakeSession(id: string, title: string, projectDir = "/work/demo"): SessionSummary {
  return {
    session_id: id,
    project_dir: projectDir,
    environment_id: "env-demo",
    folders: [projectDir],
    model: "fake/model",
    reasoning: false,
    isolation: "tier 0 · folder policy",
    title,
    status: "idle",
    status_detail: null,
    resume_policy: { mode: "wait_for_reset", at_time: null, retry_every_minutes: 30, max_wait_hours: 12 },
    background: false,
    hold: null,
    persistent: false,
    worktrees: [],
    pinned: false,
    archived: false,
    archived_at: null,
    created_at: 1_700_000_000_000,
    read_only: false,
    reaches_further: false,
  };
}

export function fakeEnvironment(id: string, name: string, folder: string): EnvironmentInfo {
  return {
    id,
    name,
    icon: null,
    color: null,
    folders: [folder],
    pinned: false,
    runtime: { kind: "local" },
    persistent_agent: false,
    pet: null,
    agent_session_id: null,
    agents: [],
    permissions: { grants: [], rules: [] },
    project_worktrees: true,
    worktree_dir: null,
    builtin: false,
    plugins: { enabled: [], disabled: [], dismissed_suggestions: [], muted_suggestion_sources: [] },
    temporary: false,
  };
}

/** What the daemon pins for a `session.create` `harness`: native, a qualified package, or a profile and the package it runs. */
const pinned = (harness: string): HarnessInfo =>
  harness === "native" ? { name: "native" } : harness.includes(":") ? { name: harness } : { name: `user:${harness}`, profile: harness };

export type FakeDaemonOptions = {
  token?: string;
  sessions?: SessionSummary[];
  environments?: EnvironmentInfo[];
};

export class FakeDaemon {
  readonly token: string;
  sessions: SessionSummary[];
  environments: EnvironmentInfo[];
  /** The model table (`models.list`); empty until a test fills it. */
  models: ModelRow[] = [];
  /** The daemon settings `config.describe` lists; none until a test adds some. */
  config: ConfigEntry[] = [];
  /** What `session.move` says each project (by id, or `unsorted`) allows that a session could not do before. */
  moveWidens: Record<string, string[]> = {};
  /** Every method the app called, in order. */
  readonly calls: { method: string; params: unknown }[] = [];
  private readonly handlers = new Map<string, Handler>();
  private readonly sockets = new Set<WebSocket>();
  private readonly http: Server;
  private readonly wss: WebSocketServer;
  private port = 0;
  /** While true the daemon is "stopped": it drops its clients and refuses new ones (`drop`). */
  private away = false;

  constructor(options: FakeDaemonOptions = {}) {
    this.token = options.token ?? "fake-token";
    this.sessions = options.sessions ?? [fakeSession("s1", "Fix the parser")];
    this.environments = options.environments ?? [fakeEnvironment("env-demo", "demo", "/work/demo")];
    this.http = createServer((_, response) => {
      response.statusCode = 426;
      response.end("WebSocket only");
    });
    // The token travels as a subprotocol (browsers cannot set headers on a WebSocket). As the
    // daemon does, a request without the right one is refused with 401 before the upgrade, and
    // `imperium.v0` is the protocol agreed.
    this.wss = new WebSocketServer({ noServer: true, handleProtocols: () => "imperium.v0" });
    this.http.on("upgrade", (request, socket, head) => {
      if (this.away) {
        socket.destroy();
        return;
      }
      if (!this.authorised(request)) {
        socket.end(["HTTP/1.1 401 Unauthorized", "Connection: close", "Content-Length: 0", "", ""].join("\r\n"));
        return;
      }
      this.wss.handleUpgrade(request, socket, head, (ws) => this.accept(ws));
    });
    this.registerDefaults();
  }

  /** Listens on a free loopback port; the connection the app is handed. */
  async start(): Promise<{ url: string; token: string }> {
    await new Promise<void>((resolve) => this.http.listen(0, "127.0.0.1", resolve));
    this.port = (this.http.address() as AddressInfo).port;
    return this.connection();
  }

  connection(): { url: string; token: string } {
    return { url: `ws://127.0.0.1:${this.port}`, token: this.token };
  }

  async stop(): Promise<void> {
    for (const socket of this.sockets) socket.terminate();
    await new Promise<void>((resolve) => this.wss.close(() => resolve()));
    await new Promise<void>((resolve) => this.http.close(() => resolve()));
  }

  /** Registers (or replaces) the answer to a method. */
  on(method: string, handler: Handler): this {
    this.handlers.set(method, handler);
    return this;
  }

  /** The answer registered for a method, so a test can wrap it (`on` with a handler that calls it). */
  handler(method: string): Handler | undefined {
    return this.handlers.get(method);
  }

  /** Sends a notification to every connected client. */
  notify(method: string, params: unknown): void {
    const text = JSON.stringify({ jsonrpc: "2.0", method, params });
    for (const socket of this.sockets) socket.send(text);
  }

  /** One session event (`session.event`), from the root agent unless `agentId` names a subagent. */
  emit(sessionId: string, event: SessionEvent, agentId = "root"): void {
    this.notify("session.event", { session_id: sessionId, agent_id: agentId, event });
  }

  /** The parameters of every call of `method` so far, in order. */
  called<T = unknown>(method: string): T[] {
    return this.calls.filter((call) => call.method === method).map((call) => call.params as T);
  }

  /** Makes `method` fail with `message`, as the daemon answers a call it cannot carry out. */
  fail(method: string, message: string): this {
    return this.on(method, () => {
      throw new RpcFailure(INTERNAL_ERROR, message);
    });
  }

  /** The daemon goes away: every client is dropped and none is accepted until `resume`. */
  drop(): void {
    this.away = true;
    for (const socket of this.sockets) socket.terminate();
  }

  /** The daemon is back on the same address. */
  resume(): void {
    this.away = false;
  }

  /** A session whose turns, queue and permission requests the test scripts (see `LiveSession`). */
  live(sessionId: string): LiveSession {
    return new LiveSession(this, sessionId);
  }

  /** Whether the upgrade request offers the token and the protocol. */
  private authorised(request: IncomingMessage): boolean {
    const offered = String(request.headers["sec-websocket-protocol"] ?? "")
      .split(",")
      .map((protocol) => protocol.trim());
    return offered.includes("imperium.v0") && offered.includes(`${TOKEN_PREFIX}${this.token}`);
  }

  /** The methods with an answer, so a test can tell what the app called that nothing answers. */
  registered(): string[] {
    return [...this.handlers.keys()];
  }

  /** Answers one request as the daemon would; a connection must handshake before anything else. */
  async dispatch(
    method: string,
    params: unknown,
    connection: Connection = { handshaken: true },
  ): Promise<{ result: unknown } | { error: { code: number; message: string; data?: unknown } }> {
    this.calls.push({ method, params });
    if (method !== "system.handshake" && !connection.handshaken) {
      return { error: { code: HANDSHAKE_REQUIRED, message: "system.handshake must come first" } };
    }
    const handler = this.handlers.get(method);
    if (!handler) return { error: { code: METHOD_NOT_FOUND, message: `unknown method: ${method}` } };
    try {
      const result = (await handler(params)) ?? null;
      if (method === "system.handshake") connection.handshaken = true;
      return { result };
    } catch (error) {
      if (error instanceof RpcFailure) {
        return { error: { code: error.code, message: error.message, ...(error.data === undefined ? {} : { data: error.data }) } };
      }
      return { error: { code: INTERNAL_ERROR, message: error instanceof Error ? error.message : String(error) } };
    }
  }

  private accept(socket: WebSocket): void {
    const connection: Connection = { handshaken: false };
    this.sockets.add(socket);
    socket.on("close", () => this.sockets.delete(socket));
    socket.on("message", async (data) => {
      let request: { id?: number; method?: string; params?: unknown };
      try {
        request = JSON.parse(String(data)) as typeof request;
      } catch {
        socket.send(JSON.stringify({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "parse error" } }));
        return;
      }
      if (typeof request.method !== "string" || typeof request.id !== "number") return;
      const answer = await this.dispatch(request.method, request.params, connection);
      socket.send(JSON.stringify({ jsonrpc: "2.0", id: request.id, ...answer }));
    });
  }

  private registerDefaults(): void {
    const handshake: HandshakeResult = {
      daemon: { name: "imperium-core", version: "0.0.0-fake" },
      protocol: PROTOCOL,
      server: false,
    };
    this.on("system.handshake", () => handshake);
    this.on("cloud.status", (): CloudStatusResult => ({
      signed_in: false,
      account: null,
      key_hint: null,
      revocation_pending: false,
      limits: { per_session_micro: null, daily_micro: null, monthly_micro: null, allow_local_api: false },
      notices: [],
      available: true,
    }));
    this.on("schedules.list", () => ({ schedules: [], paused: false }));
    this.on("schedules.history", () => ({ runs: [] }));
    this.on("models.list", (): ModelListResult => ({ models: this.models, prefer: "cheapest", rules: 0 }));
    this.on(
      "models.local",
      (): LocalModelListResult => ({
        enabled: false,
        folders: [],
        configured_folders: [],
        default_model: null,
        models: [],
        skipped: [],
        hardware: null,
        runtime: null,
        local_enabled: true,
      }),
    );
    this.on("session.list", (): SessionListResult => ({ sessions: this.sessions }));
    // A new session in an environment: listed, announced (`session.created`) and answered.
    this.on("session.create", (params): SessionCreateResult => {
      const { environment_id, model, profile: harness } = params as SessionCreateParams;
      const environment = this.environments.find((env) => env.id === environment_id) ?? this.environments[0];
      const session: SessionSummary = {
        ...fakeSession(`s${this.sessions.length + 1}`, "", environment.folders[0]),
        environment_id: environment.id,
        folders: environment.folders,
        model: model ?? null,
        created_at: Date.now(),
        // The harness pinned at creation, as the daemon reports it: a profile runs its package.
        ...(harness === undefined ? {} : { harness: pinned(harness) }),
      };
      this.sessions = [...this.sessions, session];
      this.notify("session.created", session);
      return {
        session_id: session.session_id,
        model: session.model,
        isolation: session.isolation,
        environment_id: session.environment_id,
        folders: session.folders,
        worktrees: [],
        warnings: [],
      };
    });
    // The changes to one session a client asks for; each is answered and, where the summary
    // changes, announced (`session.updated`).
    this.on("session.control", (params): SessionControlResult => {
      const { session_id, action, model, effort, permission_mode, title, pinned } = params as SessionControlParams;
      const reasoning = (spec: string | null) => this.models.some((row) => row.spec === spec && row.reasoning);
      const change = (patch: Partial<SessionSummary>): void => {
        this.sessions = this.sessions.map((session) => (session.session_id === session_id ? { ...session, ...patch } : session));
        const now = this.sessions.find((session) => session.session_id === session_id);
        if (now) this.notify("session.updated", now);
      };
      if (action === "set_model") change({ model, reasoning: reasoning(model) });
      if (action === "set_effort") change({ effort });
      if (action === "set_permission_mode") change({ permission_mode });
      if (action === "rename" && title !== undefined) change({ title });
      if (action === "set_pinned") change({ pinned: pinned ?? false });
      if (action === "archive") change({ archived: true, archived_at: Date.now() });
      if (action === "unarchive") change({ archived: false, archived_at: null });
      const session = this.sessions.find((row) => row.session_id === session_id);
      return {
        model: session?.model ?? null,
        ...(effort ? { effort } : {}),
        ...(permission_mode ? { permission_mode } : {}),
        reasoning: reasoning(session?.model ?? null),
        context: null,
      };
    });
    this.on("session.skills", () => ({ skills: [] }));
    // No requests kept, until a test scripts some.
    this.on("session.requests", (params) => ({ session_id: (params as { session_id: string }).session_id, items: [] }));
    // Local search: another provider is chosen and nothing is installed, so its card offers nothing.
    this.on(
      "local_search.status",
      (): LocalSearchStatusResult => ({
        state: "not_installed",
        selected: false,
        commit: null,
        previous: null,
        pinned: "0".repeat(40),
        update_available: false,
        offer: null,
        job: null,
        engines: [],
        problem: null,
        licence: "AGPL-3.0",
        source: "https://github.com/searxng/searxng",
      }),
    );
    this.on("config.describe", (): ConfigDescribeResult => ({ entries: this.config, user_file: "/config/imperium.toml" }));
    this.on("session.subscribe", (): SessionSubscribeResult => ({ history: [] }));
    this.on("mods.list", (): ModListResult => ({ mods: [], problems: [] }));
    this.on("approvals.list", (): ApprovalListResult => ({ approvals: [] }));
    // The header asks; the other pool calls stay unanswered, as from a daemon without the pool.
    this.on("pool.worker.status", () => ({ enabled: false, addresses: [], paused: false, on_battery: false }));
    // Read at start by the app: nothing away, no notices, no workers, no scoped tasks.
    this.on("notices.list", () => ({ notices: [] }));
    this.on("remote.status", () => ({ on: false }));
    this.on("voice.status", () => ({ language: "auto", model: "base", english_only: false, partials: false }));
    this.on("handover.status", () => ({ state: "none", unreturned: [] }));
    // The daemon refuses this for a session nothing came back to.
    this.on("handover.decide", () => {
      throw new RpcFailure(INVALID_PARAMS, "nothing came back to this session");
    });
    this.on("scope.list", () => ({ scopes: [], pins: [] }));
    this.on("pool.status", () => ({ workers: [] }));
    this.on("pool.relay.status", () => ({ on: false, remote_access: false, capped: false }));
    this.on("pool.relay.set", (params) => ({ on: (params as { on: boolean }).on, remote_access: false, capped: false }));
    this.on(
      "budgets.get",
      (): BudgetsResult => ({
        settings: { week_start: "monday", month_start_day: 1, thresholds: [], limits: [] },
        status: [],
      }),
    );
    // A move to another project: `moveWidens` says what each project allows more, which the caller
    // has to accept first; then the session is listed there and announced.
    this.on("session.move", (params): SessionMoveResult => {
      const { session_id, environment_id, accepted } = params as SessionMoveParams;
      const target = this.environments.find((env) => env.id === environment_id);
      if (this.sessions.find((session) => session.session_id === session_id)?.status === "working") {
        throw new RpcFailure(INVALID_PARAMS, "This session cannot be moved: a turn is running: wait for it to end, then move it.");
      }
      const widens = this.moveWidens[environment_id ?? "unsorted"] ?? [];
      if (widens.some((line) => !accepted.includes(line))) return { moved: false, widens };
      this.sessions = this.sessions.map((session) =>
        session.session_id === session_id
          ? { ...session, environment_id: environment_id ?? "unsorted", folders: target?.folders ?? session.folders, project_dir: target?.folders[0] ?? session.project_dir }
          : session,
      );
      this.notify("session.updated", this.sessions.find((session) => session.session_id === session_id));
      return { moved: true, widens };
    });
    this.on("environments.list", (): EnvironmentListResult => ({ environments: this.environments, git: [] }));
    // A new environment: listed and announced (`environments.changed`). The window that makes one
    // also asks for the pets and the global permissions.
    this.on("environments.create", (params): EnvironmentInfo => {
      const { name, icon, color, folders } = params as EnvironmentCreateParams;
      const id = `env-${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}`;
      const environment = { ...fakeEnvironment(id, name, folders[0] ?? ""), folders, icon: icon ?? null, color: color ?? null };
      this.environments = [...this.environments, environment];
      this.notify("environments.changed", { environments: this.environments, git: [] });
      return environment;
    });
    this.on("pet.list", (): PetListResult => ({ pets: [], selected: null, state: null }));
    this.on("permissions.get", (): PermissionsResult => ({ global: { grants: [], rules: [] }, presets: [] }));
    // The panels beside the session ask for these as soon as they are shown.
    this.on(
      "models.config",
      (): ModelConfigResult => ({
        local: [],
        table: [],
        defaults: {
          context: 8192,
          context_auto: false,
          pool_tokens: 8192,
          pool_max: 8192,
          pool_fixed: false,
          pool_clamped: false,
          slots: 1,
          cache_type_k: "f16",
          cache_type_v: "f16",
          flash_attn: "auto",
          max_gpu_layers: null,
          max_wait_s: 60,
          max_output_tokens: 4096,
          extra_args: [],
          draft_model: null,
          draft_max: null,
          draft_min: null,
          draft_gpu_layers: null,
        },
        cache_types: ["f16"],
        file: "/config/imperium.toml",
        hidden: [],
        disabled: [],
        default_model: null,
      }),
    );
    this.on("models.downloads", (): ModelDownloadsResult => ({ jobs: [] }));
    const updateCheck: RuntimeUpdateCheck = {
      enabled: false,
      checked_at: null,
      latest: null,
      current: null,
      available: false,
      target: "unsupported",
      target_dir: null,
      pack: null,
      bytes: null,
      digests: [],
      source: "fake",
      message: null,
    };
    this.on("runtime.check_update", (): RuntimeUpdateCheck => updateCheck);
    this.on(
      "runtime.status",
      (): RuntimeStatusResult => ({
        source: "detected",
        pack: "cpu",
        suggested_pack: "cpu",
        server_path: "",
        installed: false,
        runs: false,
        version: null,
        devices: [],
        gpu_visible: null,
        problem: null,
        summary: "no local runtime in the harness",
        llama_cpp_ref: "",
        candidates: [],
        install: null,
        backend: "cpu",
        auto_install: false,
        build: null,
        pinned_build: null,
        install_kind: "other",
        update: null,
        update_job: null,
        update_check: updateCheck,
        offers: [],
      }),
    );
    this.on(
      "system.resources",
      (): ResourceSnapshot => ({
        taken_at_ms: 0,
        cpu: { total_percent: 0, per_core: [] },
        memory: { ram_used_bytes: 0, ram_total_bytes: 0, swap_used_bytes: 0, swap_total_bytes: 0 },
        gpus: [],
        processes: [],
        local_models: [],
        endpoints: [],
        units: [],
        watchdog_events: [],
      }),
    );
    this.on("system.resources_subscribe", () => null);
    // The project layout file (`.imperium/layout.json`) is read at start through the session's
    // roots; the demo repository has none, so `files.read` answers as the daemon does for a
    // missing file.
    this.on("files.roots", (): FilesRootsResult => ({ roots: [{ index: 0, label: "demo", path: "/demo", kind: "folder" }] }));
    this.on("files.read", () => {
      throw new RpcFailure(INVALID_PARAMS, "no such file");
    });
    this.on("budgets.usage", (): UsageReport => ({ days: [], environments: [], endpoints: [], models: [] }));
    this.on("worktrees.list", (): WorktreesListResult => ({ worktrees: [] }));
    this.on("worktrees.location", (): WorktreesLocationResult => ({ location: "in-repo", path: "<repo>/.worktrees/<branch>", moved: false }));
    this.on(
      "session.review",
      (): SessionReviewResult => ({
        available: false,
        reason: "the harness has no repository",
        since: null,
        checkpoints: [],
        files: [],
        suggested_message: "",
        repos: [],
        gh: false,
      }),
    );
  }
}

const NO_USAGE = { prompt_tokens: 0, completion_tokens: 0, cached_tokens: 0 };

/**
 * A session the test drives turn by turn. It answers `session.send`, `session.queue` and
 * `session.respond` as the daemon does (a message sent while a turn runs waits in the queue; a
 * steered one joins the turn; an answered permission request ends its tool call), and the test
 * calls the methods below for what the agent does.
 */
export class LiveSession {
  /** A turn is running. */
  busy = false;
  queue: QueuedMessage[] = [];
  /** The answer to each permission request, by request id. */
  readonly decisions = new Map<number, PermissionDecision>();
  private readonly asking = new Map<number, string>();
  private readonly daemon: FakeDaemon;
  private readonly sessionId: string;
  private queued = 0;

  constructor(daemon: FakeDaemon, sessionId: string) {
    this.daemon = daemon;
    this.sessionId = sessionId;
    daemon.on("session.send", (params) => {
      const { session_id, text, mode, agent_id } = params as SessionSendParams;
      if (session_id !== sessionId || agent_id) return null;
      if (this.busy) this.enqueue(text, mode === "steer");
      else this.begin(text);
      return null;
    });
    daemon.on("session.queue", (params) => {
      const { session_id, action, id, text } = params as SessionQueueParams;
      if (session_id !== sessionId) return { messages: [] };
      const message = this.queue.find((waiting) => waiting.id === id);
      if (action === "edit" && message && text !== undefined) message.text = text;
      if (action === "remove") this.queue = this.queue.filter((waiting) => waiting.id !== id);
      if (action === "steer" && message) {
        message.steer = true;
      }
      if (action !== "list") this.event({ type: "queue_changed", messages: this.queue });
      return { messages: this.queue };
    });
    daemon.on("session.respond", (params) => {
      const { session_id, request_id, decision } = params as SessionRespondParams;
      if (session_id !== sessionId) return null;
      this.decisions.set(request_id, decision);
      const call = this.asking.get(request_id);
      if (call) {
        const ok = typeof decision === "object" ? "allow_always" in decision : decision !== "deny";
        this.event({ type: "tool_finished", call_id: call, ok, output: ok ? "done" : "denied by the user" });
      }
      // The protocol's empty `Accepted`, which the app checks for.
      return {};
    });
  }

  event(event: SessionEvent, agentId?: string): void {
    this.daemon.emit(this.sessionId, event, agentId);
  }

  /** A turn starts on `text`. */
  begin(text: string): void {
    this.busy = true;
    this.event({ type: "turn_started", text });
    this.event({ type: "status_changed", status: "working", detail: null });
  }

  /** The reply grows by `text`. */
  say(text: string, agentId?: string): void {
    this.event({ type: "text_delta", text }, agentId);
  }

  /** A finished run of reasoning. */
  think(text: string, durationMs = 1_000): void {
    this.event({ type: "thinking_delta", text });
    this.event({ type: "thinking_finished", duration_ms: durationMs });
  }

  /** A tool call that ran to its end. */
  tool(callId: string, tool: string, summary: string, output: string): void {
    this.event({ type: "tool_started", call_id: callId, tool, summary, arguments: "{}" });
    this.event({ type: "tool_finished", call_id: callId, ok: true, output, tool });
  }

  /**
   * A tool call that waits for the user's permission, with the answers in `offer`; without one, as a
   * daemon that predates them asks.
   */
  ask(requestId: number, tool: string, summary: string, offer?: { options: PermissionOption[]; suggested_rules?: PermissionRule[] }): void {
    const callId = `ask-${requestId}`;
    this.asking.set(requestId, callId);
    this.event({ type: "tool_started", call_id: callId, tool, summary, arguments: "{}" });
    this.event({ type: "permission_requested", request_id: requestId, tool, summary, ...offer });
  }

  /** The agent delegates a task to a subagent, which starts working. */
  spawn(taskId: string, title: string): void {
    this.event({ type: "task_spawned", task_id: taskId, brief: title, model: "fake/model", title });
  }

  /** The turn ends. */
  end(): void {
    this.busy = false;
    this.event({ type: "turn_completed", usage: NO_USAGE, cost_usd: 0, steps: 1 });
    this.event({ type: "status_changed", status: "idle", detail: null });
  }

  /** The running turn consumes all steering in arrival order at its next model boundary. */
  deliverSteering(interruptedModel = false): void {
    const steering = this.queue.filter((message) => message.steer);
    this.queue = this.queue.filter((message) => !message.steer);
    this.event({ type: "queue_changed", messages: this.queue });
    for (const [index, message] of steering.entries()) {
      this.event({
        type: "steered",
        id: message.id,
        text: message.text,
        paused: [],
        ...(index === 0 && interruptedModel ? { interrupted_model: true } : {}),
      });
    }
  }

  private enqueue(text: string, steer: boolean): void {
    this.queued += 1;
    this.queue = [...this.queue, { id: `q${this.queued}`, text, steer }];
    this.event({ type: "queue_changed", messages: this.queue });
  }
}
