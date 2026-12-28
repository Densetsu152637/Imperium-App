// The data the journeys give the fake daemon: a model table, a review, local models, connectors
// and plugins. Each is typed by `@imperium/protocol`, so a renamed field fails the typecheck.

import type {
  CatalogServer,
  DownloadJob,
  HfFilesResult,
  InstalledPlugin,
  LocalModelListResult,
  LocalModelRow,
  MarketplaceInfo,
  McpCatalogResult,
  McpListResult,
  McpLoginResult,
  McpSaveParams,
  McpSaveResult,
  McpServerInfo,
  McpStatus,
  ModelRow,
  ModelTestResult,
  PluginHookRun,
  PluginListing,
  PluginPreview,
  PluginsBrowseResult,
  PluginsInstallResult,
  PluginsListResult,
  PluginsMarketplaceListResult,
  PluginsSuggestionsResult,
  PrStatus,
  ReviewFile,
  ReviewHunk,
  RuntimeInstallJob,
  RuntimeStatusResult,
  RuntimeUpdateCheck,
  SessionCheckpoint,
  SessionReviewCommitParams,
  SessionReviewCommitResult,
  SessionReviewHunkParams,
  SessionReviewHunkResult,
  SessionReviewPullRequestParams,
  SessionReviewPullRequestResult,
  SessionReviewResult,
} from "@imperium/protocol";

import { INVALID_PARAMS, RpcFailure, type FakeDaemon } from "./fake-daemon.ts";

/** A hosted model with a configured endpoint. */
export function cloudModel(id: string, reasoning: boolean): ModelRow {
  return {
    id,
    spec: `cloud:${id}`,
    alias: null,
    location: "cloud",
    tier: "standard",
    tags: [],
    input_usd_per_mtok: 1,
    output_usd_per_mtok: 2,
    endpoint_configured: true,
    context_window: 100_000,
    enabled: true,
    reasoning,
  };
}

/** Two hosted models: `swift` does not reason, `sage` does. */
export const MODEL_TABLE: ModelRow[] = [cloudModel("swift", false), cloudModel("sage", true)];

/** A connector in the catalogue that signs in with OAuth: nothing to fill in. */
export const CATALOG_SERVER: CatalogServer = {
  id: "tracker",
  name: "Tracker",
  description: "Issues and projects from the Tracker service.",
  category: "Productivity",
  icon: null,
  publisher: "Tracker",
  homepage: null,
  command: null,
  args: [],
  env: {},
  url: "https://mcp.tracker.test/mcp",
  headers: {},
  bearer: null,
  fields: [],
};

/**
 * Connectors: a catalogue with one server, installed with `mcp.install`, signed in with
 * `mcp.login` and switched with `mcp.set_enabled`. Returns the installed servers, as they change.
 */
export function fakeConnectors(
  daemon: FakeDaemon,
  testStatus: (server: McpServerInfo) => McpStatus = (server) => server.status,
): { servers: McpServerInfo[] } {
  const state = { servers: [] as McpServerInfo[] };
  const replace = (server: McpServerInfo): McpSaveResult => {
    state.servers = [...state.servers.filter((one) => one.name !== server.name), server];
    return { server };
  };
  const named = (name: string): McpServerInfo => {
    const server = state.servers.find((one) => one.name === name);
    if (!server) throw new RpcFailure(INVALID_PARAMS, `no connector named ${name}`);
    return server;
  };
  daemon.on(
    "mcp.list",
    (): McpListResult => ({ servers: state.servers, plugins: [], skills: [], agents: [], user_file: "/config/imperium.toml", problems: [] }),
  );
  daemon.on("mcp.catalog", (): McpCatalogResult => ({ entries: [CATALOG_SERVER], override_file: "/config/catalog.toml", problems: [] }));
  daemon.on("mcp.install", (params) => {
    const { name } = params as { name: string };
    return replace({
      name,
      config: {
        command: null,
        args: [],
        env: {},
        secret_env: {},
        url: CATALOG_SERVER.url,
        headers: {},
        bearer_secret: null,
        allow: [],
        enabled: true,
        timeout_s: null,
        catalog: CATALOG_SERVER.id,
      },
      status: { state: "untested", tools: [], error: null, checked_at: null, missing_secrets: [], sign_in: "needs_sign_in" },
    });
  });
  // The sign-in finishes in the user's browser; here it is done as soon as it is asked for.
  daemon.on("mcp.login", (params): McpLoginResult => {
    const server = named((params as { name: string }).name);
    replace({ ...server, status: { ...server.status, state: "connected", tools: ["search_issues"], sign_in: "signed_in" } });
    return { authorization_url: "https://tracker.test/oauth/authorize" };
  });
  daemon.on("mcp.save", (params): McpSaveResult => {
    const { name, config } = params as McpSaveParams;
    const previous = named(name);
    const limits = config.limits === undefined ? previous.config.limits : config.limits;
    if (config.url && limits) throw new RpcFailure(INVALID_PARAMS, "local process limits need a stdio connector");
    const saved = { ...config };
    if (limits === undefined) delete saved.limits;
    else saved.limits = limits;
    return replace({
      name,
      config: saved,
      status: { ...previous.status, state: "untested", error: null },
    });
  });
  daemon.on("mcp.test", (params): McpStatus => testStatus(named((params as { name: string }).name)));
  daemon.on("mcp.set_enabled", (params) => {
    const { name, enabled } = params as { name: string; enabled: boolean };
    const server = named(name);
    return replace({ ...server, config: { ...server.config, enabled }, status: { ...server.status, state: enabled ? "connected" : "disabled" } });
  });
  return state;
}

/** A plugin a marketplace lists: one skill and one hook, so installing it needs the user's approval. */
export const PLUGIN_LISTING: PluginListing = {
  id: "changelog@house",
  name: "changelog",
  marketplace: "house",
  description: "Writes a changelog from the commits since the last tag.",
  version: "1.0.0",
  author: "Imperium",
  homepage: null,
  license: "MIT",
  category: "Writing",
  keywords: [],
  tags: [],
  source_kind: "git",
  source: "https://example.test/house/changelog.git",
  components: { skills: ["changelog"], commands: [], agents: [], hooks: 1, mcp_servers: [] },
};

/** The command the plugin runs after each commit, which is what the user approves. */
const HOOK: PluginHookRun = { event: "PostToolUse", matcher: "git_commit", command: "node write-changelog.js", url: null, launcher: false };

/**
 * Plugins: one marketplace listing one plugin, previewed with `plugins.inspect` and installed
 * with `plugins.install`. An installed plugin is withheld until the user approves it in the
 * app's own dialog: a test answers `plugin_approve` with `install` and `approve`, as the shell
 * installs the plugin and has the daemon record the approval.
 */
export function fakePlugins(daemon: FakeDaemon): { installed: InstalledPlugin[]; install(): PluginsInstallResult; approve(name: string): void } {
  const state = {
    installed: [] as InstalledPlugin[],
    install,
    /** Approves an installed plugin, by its name or its id (`name@marketplace`). */
    approve(name: string): void {
      state.installed = state.installed.map((plugin) =>
        plugin.name === name || plugin.id === name ? { ...plugin, withheld: false, reason: null, approval: "approved", enabled: true } : plugin,
      );
    },
  };
  const marketplace: MarketplaceInfo = {
    name: "house",
    source: "https://example.test/house/marketplace.git",
    revision: null,
    kind: "git",
    built_in: false,
    enabled: true,
    commit: "0123456789abcdef0123456789abcdef01234567",
    refreshed_unix_ms: 1_700_000_000_000,
    plugin_count: 1,
    problems: [],
  };
  daemon.on("plugins.marketplace_list", (): PluginsMarketplaceListResult => ({ marketplaces: [marketplace] }));
  daemon.on("plugins.browse", (): PluginsBrowseResult => ({ plugins: [PLUGIN_LISTING], problems: [] }));
  daemon.on("plugins.list", (): PluginsListResult => ({ plugins: state.installed, problems: [] }));
  daemon.on(
    "plugins.suggestions",
    (): PluginsSuggestionsResult => ({ source_folder: null, trusted: false, muted: false, marketplaces: [], plugins: [] }),
  );
  daemon.on(
    "plugins.inspect",
    (): PluginPreview => ({
      id: PLUGIN_LISTING.id,
      name: PLUGIN_LISTING.name,
      marketplace: marketplace.name,
      marketplace_source: marketplace.source,
      marketplace_commit: marketplace.commit,
      source_kind: PLUGIN_LISTING.source_kind,
      source: PLUGIN_LISTING.source,
      commit: "89abcdef0123456789abcdef0123456789abcdef",
      description: PLUGIN_LISTING.description,
      version: PLUGIN_LISTING.version,
      author: PLUGIN_LISTING.author,
      homepage: null,
      license: PLUGIN_LISTING.license,
      hooks: [HOOK],
      servers: [],
      launcher: false,
      skills: ["changelog"],
      commands: [],
      agents: [],
      commands_with_shell: [],
      harnesses: [],
      sha256: "a".repeat(64),
      runs_digest: "b".repeat(64),
      installed: null,
      notes: [],
    }),
  );
  /** Installs the listed plugin, withheld; the app's shell does the same before it asks for an approval. */
  function install(): PluginsInstallResult {
    state.installed = [
      {
        name: PLUGIN_LISTING.name,
        folder: "/config/plugins/changelog",
        id: PLUGIN_LISTING.id,
        origin: "user",
        source: PLUGIN_LISTING.source,
        commit: "89abcdef0123456789abcdef0123456789abcdef",
        approval: null,
        enabled: false,
        decided_by: "default",
        withheld: true,
        reason: "not approved yet",
        hooks: 1,
        servers: [],
        harnesses: [],
        required_secrets: [],
        missing_secrets: [],
      },
    ];
    return { name: PLUGIN_LISTING.name, path: "/config/plugins/changelog", withheld: true, reason: "not approved yet", notes: [] };
  }
  daemon.on("plugins.install", install);
  return state;
}

const hunk = (id: string, start: number, lines: string[]): ReviewHunk => ({
  id,
  header: `@@ -${start},2 +${start},3 @@`,
  old_start: start,
  old_lines: 2,
  new_start: start,
  new_lines: 3,
  lines,
});

/** What the agent changed in the demo repository: two files, the first with two hunks. */
export const REVIEW_FILES: ReviewFile[] = [
  {
    id: "f1",
    repo: "/work/demo",
    path: "src/parser.rs",
    status: "modified",
    binary: false,
    hunks: [
      hunk("h1", 10, [" fn parse() {", "+    let last = tokens.len();", " }"]),
      hunk("h2", 40, [" fn peek() {", "+    self.index += 0;", " }"]),
    ],
  },
  {
    id: "f2",
    repo: "/work/demo",
    path: "notes/scratch.md",
    status: "added",
    binary: false,
    hunks: [hunk("h3", 1, ["+scratch notes"])],
  },
];

const PR_URL = "https://github.com/imperium/demo/pull/7";

/**
 * A review of a session's changes (`session.review`): two checkpoints to review since, hunks
 * accepted or rejected one by one or a file at a time (`session.review_hunk`), a commit and a
 * pull request, each asked first and done once confirmed. Opening the pull request binds it to
 * the session, as the daemon does. Returns what is still to review and what was done.
 */
export function fakeReview(daemon: FakeDaemon, sessionId: string): { files: ReviewFile[]; since: (number | null)[]; committed: string[]; opened: boolean } {
  const state = { files: REVIEW_FILES.map((file) => ({ ...file, hunks: [...file.hunks] })), since: [] as (number | null)[], committed: [] as string[], opened: false };
  const checkpoint = (number: number, prompt: string): SessionCheckpoint => ({
    number,
    at_unix_ms: 1_700_000_000_000 + number * 60_000,
    kind: "turn",
    prompt,
    repos: [{ root: "/work/demo", commit: `${number}`.repeat(40), reference: `refs/imperium/checkpoints/${number}` }],
    conversation: true,
  });
  daemon.on("session.review", (params): SessionReviewResult => {
    const { since } = params as { since: number | null };
    state.since.push(since);
    return {
      available: true,
      reason: null,
      since,
      checkpoints: [checkpoint(1, "Fix the parser"), checkpoint(2, "Add notes")],
      files: state.files,
      suggested_message: "Fix the off-by-one in the parser",
      repos: ["/work/demo"],
      gh: true,
    };
  });
  // Accepting or rejecting takes the change off the list; `file:<id>` is every hunk of the file.
  daemon.on("session.review_hunk", (params): SessionReviewHunkResult => {
    const { path, hunk: which } = params as SessionReviewHunkParams;
    const file = state.files.find((one) => one.path === path);
    if (!file) throw new RpcFailure(INVALID_PARAMS, `no changed file ${path}`);
    const left = which.startsWith("file:") ? [] : file.hunks.filter((one) => one.id !== which);
    state.files = left.length > 0 ? state.files.map((one) => (one === file ? { ...file, hunks: left } : one)) : state.files.filter((one) => one !== file);
    return { file: left.length > 0 ? { ...file, hunks: left } : null };
  });
  daemon.on("session.review_commit", (params): SessionReviewCommitResult => {
    const { message, confirmed } = params as SessionReviewCommitParams;
    const files = state.files.map((file) => file.path);
    if (!confirmed) return { committed: false, needs_confirmation: true, commit: null, files };
    // The files stay in the review: they are still changes since the checkpoint, now committed.
    state.committed.push(message);
    return { committed: true, needs_confirmation: false, commit: "c0ffee0123456789", files };
  });
  daemon.on("session.review_pull_request", (params): SessionReviewPullRequestResult => {
    const { confirmed, title } = params as SessionReviewPullRequestParams;
    const command = "git push -u origin fix/parser && gh pr create";
    if (!confirmed) return { opened: false, needs_confirmation: true, url: null, branch: "fix/parser", command };
    state.opened = true;
    const status: PrStatus = {
      url: PR_URL,
      repo: "imperium/demo",
      number: 7,
      title,
      state: "open",
      draft: false,
      head_sha: "c0ffee0123456789",
      base: "main",
      branch: "fix/parser",
      checks: { passed: 0, failed: 0, pending: 2, failing_names: [] },
      review: "review_required",
      mergeable: "mergeable",
      merge_state: "blocked",
      allowed_methods: ["squash"],
      auto_fix: false,
      auto_merge: { enabled: false },
      auto_archive_on_close: false,
      untrusted_handled: false,
      ignored_comments: 0,
      updated_at: 1_700_000_100_000,
    };
    daemon.on("pull_requests.status", () => status);
    daemon.sessions = daemon.sessions.map((session) => (session.session_id === sessionId ? { ...session, pull_request_url: PR_URL } : session));
    const session = daemon.sessions.find((one) => one.session_id === sessionId);
    if (session) daemon.notify("session.updated", session);
    daemon.notify("pull_requests.changed", { session_id: sessionId, status });
    return { opened: true, needs_confirmation: false, url: PR_URL, branch: "fix/parser", command };
  });
  return state;
}

const GIB = 1024 ** 3;

/** A downloaded GGUF model as `models.local` lists it; `loaded` once a test has run it. */
export function localModel(id: string, loaded: boolean): LocalModelRow {
  return {
    id,
    alias: null,
    reasoning: false,
    runtime: "llamacpp",
    path: `/models/${id}.gguf`,
    repo: "house/tiny-GGUF",
    mmproj: null,
    problem: null,
    architecture: "qwen3",
    quantization: "Q4_K_M",
    parts: 1,
    size_bytes: 2 * GIB,
    context_length: 32_768,
    required_bytes: 3 * GIB,
    placement: "cpu",
    gpu_layers: 0,
    vram_bytes: 0,
    ram_bytes: 3 * GIB,
    layers: 28,
    pool_clamped: false,
    loaded,
    slots: 1,
    slots_in_use: 0,
    queued: 0,
    cpu_lane: false,
    tokens_per_s: loaded ? 21 : null,
    context: 8_192,
    context_auto: false,
    pool_tokens: 8_192,
    pool_reserved_tokens: 0,
    enabled: true,
    own_enabled: true,
  };
}

/**
 * Local models from nothing: the switch (`config.set` on `models.local.enabled`), the llama.cpp
 * runtime offered and installed (`runtime.check_update`, `runtime.install`, with progress), a
 * model listed and downloaded from Hugging Face (`models.hf_files`, `models.download`, with
 * progress), and a test that loads it (`models.test`). Each step finishes as soon as it is asked
 * for. Returns the state, as it changes.
 */
export function fakeLocalModels(daemon: FakeDaemon) {
  let nextListing: (() => Promise<void>) | undefined;
  const state = {
    on: false,
    runtimeInstalled: false,
    models: [] as LocalModelRow[],
    holdNextListing: () => {
      let captured = () => {};
      let release = () => {};
      const started = new Promise<void>((resolve) => { captured = resolve; });
      const held = new Promise<void>((resolve) => { release = resolve; });
      nextListing = () => {
        captured();
        return held;
      };
      return { started, release };
    },
  };
  const RELEASE = "b6000";
  daemon.on(
    "models.local",
    async (): Promise<LocalModelListResult> => {
      const snapshot: LocalModelListResult = {
        enabled: state.models.length > 0,
        folders: ["/models"],
        configured_folders: [],
        default_model: null,
        models: [...state.models],
        skipped: [],
        hardware: {
          gpus: [],
          ram_total_bytes: 32 * GIB,
          ram_available_bytes: 24 * GIB,
          cpu_cores: 8,
          unified_memory: false,
          overridden: false,
          budget_vram_bytes: 0,
          budget_ram_bytes: 24 * GIB,
        },
        runtime: { pack: "cpu", server_path: state.runtimeInstalled ? "/runtime/llama-server" : "", installed: state.runtimeInstalled, llama_cpp_ref: RELEASE, auto_install: false },
        local_enabled: state.on,
      };
      const wait = nextListing;
      nextListing = undefined;
      await wait?.();
      return snapshot;
    },
  );
  daemon.on("config.set", (params) => {
    const { key, value } = params as { key: string; value: unknown };
    if (key === "models.local.enabled") state.on = value === true;
    return {
      entry: { key, section: key.split(".")[0], label: key, description: "", kind: "bool", options: [], default: true, value, source: "user", restart: false },
      restart: false,
      overridden: false,
    };
  });

  // The runtime: the latest release is known, so the app can say what it would download.
  const check = (): RuntimeUpdateCheck => ({
    enabled: true,
    checked_at: 1_700_000_000,
    latest: RELEASE,
    current: state.runtimeInstalled ? RELEASE : null,
    available: false,
    target: "managed",
    target_dir: "/runtime",
    pack: "cpu",
    bytes: 40 * 1024 ** 2,
    digests: [],
    source: "https://github.com/ggml-org/llama.cpp/releases",
    message: null,
  });
  daemon.on("runtime.check_update", check);
  daemon.on(
    "runtime.status",
    (): RuntimeStatusResult => ({
      source: state.runtimeInstalled ? "pack" : "detected",
      pack: "cpu",
      suggested_pack: "cpu",
      server_path: state.runtimeInstalled ? "/runtime/llama-server" : "",
      installed: state.runtimeInstalled,
      runs: state.runtimeInstalled,
      version: state.runtimeInstalled ? RELEASE : null,
      devices: [],
      gpu_visible: null,
      problem: null,
      summary: state.runtimeInstalled ? "llama-server runs" : "llama-server is not installed",
      llama_cpp_ref: RELEASE,
      candidates: [],
      install: null,
      backend: "cpu",
      auto_install: false,
      build: null,
      pinned_build: null,
      install_kind: "other",
      update: null,
      update_job: null,
      update_check: check(),
      offers: state.runtimeInstalled
        ? []
        : [{ runtime: "llamacpp", source: "https://github.com/ggml-org/llama.cpp/releases", message: "Local models need the llama.cpp runtime.", bytes: 40 * 1024 ** 2, command: "imperium runtime install" }],
    }),
  );
  daemon.on("runtime.install", (): RuntimeInstallJob => {
    const total = 40 * 1024 ** 2;
    state.runtimeInstalled = true;
    daemon.notify("runtime.install_progress", { pack: "cpu", state: "done", done_bytes: total, total_bytes: total, message: null } satisfies RuntimeInstallJob);
    return { pack: "cpu", state: "running", done_bytes: 0, total_bytes: total, message: null };
  });

  // A download: one quantisation that fits, done at once.
  daemon.on(
    "models.hf_files",
    (params): HfFilesResult => ({
      repo: (params as { repo: string }).repo,
      revision: "main",
      variants: [{ name: "Q4_K_M", runtime: "llamacpp", model_id: "tiny-q4", files: ["tiny-Q4_K_M.gguf"], size_bytes: 2 * GIB, fit: "cpu" }],
      default: "Q4_K_M",
      projectors: [],
      files: [{ path: "tiny-Q4_K_M.gguf", size_bytes: 2 * GIB, sha256: null }],
      download_dir: "/models",
    }),
  );
  daemon.on("models.download", (params): DownloadJob => {
    const { repo } = params as { repo: string };
    const job: DownloadJob = {
      job_id: "d1",
      repo,
      revision: "main",
      variant: "Q4_K_M",
      model: "tiny-q4",
      files: ["tiny-Q4_K_M.gguf"],
      dir: "/models",
      file: "tiny-Q4_K_M.gguf",
      file_done_bytes: 0,
      file_total_bytes: 2 * GIB,
      done_bytes: 0,
      total_bytes: 2 * GIB,
      state: "running",
      message: null,
    };
    state.models = [localModel("tiny-q4", false)];
    daemon.notify("models.download_progress", { ...job, state: "done", done_bytes: job.total_bytes, file_done_bytes: job.total_bytes } satisfies DownloadJob);
    return job;
  });
  // A test loads the model and sends one prompt; the model stays loaded.
  daemon.on("models.test", (params): ModelTestResult => {
    const { model } = params as { model: string };
    state.models = state.models.map((row) => (`llamacpp:${row.id}` === model ? localModel(row.id, true) : row));
    return { model, ok: true, reply: "Hello.", message: null, load_seconds: 2, seconds: 1, completion_tokens: 3, tokens_per_s: 21 };
  });
  return state;
}

/**
 * Local models with their switches: `models.local`, `models.config` and `models.set_config`
 * follow `state.disabled`, so a model turned off or on is listed as such afterwards.
 */
export function fakeSwitchedModels(daemon: FakeDaemon, ids: string[], disabled: string[], offRows: string[] = []) {
  const state = { ids, disabled: new Set(disabled.map((id) => `llamacpp:${id}`)), localOn: true };
  // As the daemon does: a model is off when its spec is listed, or its only table row is off.
  const on = (id: string) => !state.disabled.has(`llamacpp:${id}`) && !offRows.includes(id);
  daemon.on("models.local", (): LocalModelListResult => ({
    enabled: true,
    folders: ["/models"],
    configured_folders: [],
    default_model: null,
    models: state.ids.map((id) => ({ ...localModel(id, false), enabled: state.localOn && on(id), own_enabled: on(id) })),
    skipped: [],
    hardware: null,
    runtime: null,
    local_enabled: state.localOn,
  }));
  const effective = {
    alias: null, context: 8192, context_auto: false, pool_tokens: 8192, pool_max: 8192, pool_fixed: false,
    pool_clamped: false, slots: 1, cache_type_k: "f16", cache_type_v: "f16", flash_attn: "auto", max_gpu_layers: null,
    max_wait_s: 60, max_output_tokens: 4096, extra_args: [], draft_model: null, draft_max: null, draft_min: null,
    draft_gpu_layers: null,
  };
  daemon.on("models.config", () => ({
    local: state.ids.map((id) => ({
      id, runtime: "llamacpp", saved: { alias: null, context_auto: false, extra_args: [] }, effective,
      required_bytes: 3 * GIB, kv_pool_bytes: 0, placement: "cpu", loaded: false, reload_pending: false, cpu_lane: false,
      context_length: 32_768, metadata_card: "", draft_in_use: null, draft_notice: null, enabled: on(id),
      weights_bytes: 2 * GIB, layers: 28, gpu_layers: 0, vram_bytes: 0, ram_bytes: 3 * GIB,
    })),
    table: offRows.map((id) => {
      const saved = { alias: null, enabled: false, tags: [] };
      return { id: `row-${id}`, spec: `llamacpp:${id}`, location: "local", endpoint_configured: true, saved, effective: { ...saved, tier: "standard" } };
    }),
    defaults: effective,
    cache_types: ["f16"],
    file: "/config/imperium.toml",
    hidden: [],
    disabled: [...state.disabled],
    default_model: null,
  }));
  daemon.on("models.set_config", (params) => {
    const { disabled: next, dry_run } = params as { disabled: string[] | null; dry_run?: boolean };
    if (!dry_run && next) state.disabled = new Set(next);
    return { applied: [], reload: [], notices: [], preview: [] };
  });
  return state;
}
