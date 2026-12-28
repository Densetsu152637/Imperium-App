use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use imperium_api::{LoadView, LocalModels, ToolProvider};
use imperium_config::{
    Config, EnvironmentConfig, EnvironmentSettings, IsolationSettings, Layer, ModelPlacement,
    Paths, SecretStore, Settings,
};
use imperium_engine::{
    Background, CatalogModel, ChatClients, ModelError, ResolvedModel, Session, SessionConfig,
    SessionMemory, TaskRequest, new_session_id, resolve_model, route,
};
use imperium_extensions::{ConfiguredHook, Extensions, Sources};
use imperium_local::supervisor::SwapDirection;
use imperium_mcp::McpTools;
use imperium_media::{
    ImageConfig, ImageGenerators, Media, MediaTools, OpenAiSpeech, Service, SpeechGenerator,
};
use imperium_memory::Store;
use imperium_policy::packs;
use imperium_protocol::jsonrpc::Notification;
use imperium_protocol::methods::{
    EnvironmentConfigResult, EnvironmentRuntime, LocalModelListResult, MODEL_RESIDENCY,
    MODEL_SWAPPED_IN, MODEL_SWAPPED_OUT, ModelListResult, ModelResidency, ModelRow, ModelSwap,
    SESSION_CREATED, SessionDeleteParams, SessionDeleteResult, SessionSummary, SessionWorktree,
};
use imperium_protocol::session::{
    AgentEvent, PermissionDecision, ROOT_AGENT, ResumePolicy, SessionEvent, SessionStatus,
};
use imperium_tools::{ProcessRunner, Remote, Runner, Sandbox, Workspace};
use imperium_web::browser::{BrowserConfig, BrowserService, ProfileMode};
use imperium_web::{
    BrowserSetup, FetchOptions, PreviewTools, SearchConfig, SearchProviders, Web, WebTools,
};
use imperium_workflow::{ContextIndex, personality};
use tokio::sync::broadcast;

use crate::approvals::Approvals;
use crate::bench::Bench;
use crate::downloads::Downloads;
use crate::environments::{EnvironmentError, Environments};
use crate::load::{self, LoadMonitor};
use crate::local::LocalRuntime;
use crate::pets::PetEngine;
use crate::phone::Devices;
use crate::project_agent::PendingBrief;
use crate::project_agent::ProjectAgents;
use crate::scheduler::Scheduler;
use crate::suggestions::{SuggestTool, Suggestions};

mod agent_config;
mod archive;
mod branch;
mod caller_keys;
mod create;
mod default_auto;
mod effort;
mod envelopes;
mod environments;
mod eval;
mod evaluate;
mod extensions;
mod handover;
pub(crate) mod harness;
mod isolation;
mod lang;
pub(crate) use extensions::plugin_switch;
mod agent_worktree;
mod config_access;
mod fork_import;
mod helpers;
mod import;
mod lifetime;
mod memory_migration;
mod merge;
mod meta;
mod model_awareness;
mod models;
mod move_reach;
mod move_session;
pub(crate) use crate::permissions::stricter;
pub(crate) use agent_worktree::{CreateWorktreeParams, CreateWorktreeResult};
mod owned;
pub use owned::OwnedRecord;
mod pack_note;
pub(crate) mod protect;
mod release;
mod services;
mod session_search;
mod sessions;
mod titles;
mod workspaces;
mod worktree_pane;
pub(crate) use environments::{AGENT_QUEUE_LIMIT, queue_full};
pub(crate) use helpers::{answer_with_recommendations, bundled_dirs, bundled_pack, created_at};
use helpers::{
    bundled_packs, environment_text, idle_ms, lock_pending, recorded_unattended, same_path,
    sandbox_for, session_attended, summary,
};
pub use meta::SessionMarks;
pub(crate) use meta::sweep_stale_meta_temps;
use meta::write_meta;
use protect::{hide_credentials_from_os_tier, protect_extension_dirs};

#[cfg(test)]
mod attended_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod write_meta_tests;
pub(crate) use archive::ArchiveError;
pub(crate) use workspaces::ROOT_SETTING as WORKSPACES_ROOT_SETTING;

/// Options for [`DaemonState::create_session_with`].
#[derive(Debug, Default)]
pub struct SessionOptions {
    /// Continue this earlier session (after a restart) instead of starting a new one.
    pub resume_id: Option<String>,
    /// The harness the root agent runs (`session.create`'s `harness`): a profile, a package or
    /// a `.ratio` file; `None`: what a resumed session recorded, else `harness.select`.
    pub harness: Option<String>,
    /// The session's mode (`session.create`'s `mode`, roadmap node MODE): chat runs the native
    /// loop, code the user's code harness. `None`: what a resumed session recorded, else the
    /// default of its environment ([`DaemonState::default_mode`]).
    pub mode: Option<imperium_protocol::methods::SessionMode>,
    /// Tools that run without asking.
    pub pre_approved: Vec<String>,
    /// Explicitly granted by a local session's creator; never read from resumed state.
    pub permission_envelope: Option<imperium_protocol::methods::PermissionEnvelope>,
    /// The frozen canonical workspace of a claimed approval, when using an approval reference.
    pub permission_envelope_root: Option<PathBuf>,
    pub launcher: Option<Arc<dyn imperium_engine::SessionLauncher>>,
    /// A persistent agent's inbox, which its session's waiting messages are kept in.
    pub queue_store: Option<Arc<dyn imperium_engine::QueueStore>>,
    pub instructions: Option<String>,
    /// Started by a schedule or a project agent: it gives way to the user's own sessions.
    pub background: bool,
    /// The schedule run a new session is ([`SessionMarks::schedule`]); a resumed session keeps
    /// what it recorded when none is given.
    pub schedule: Option<imperium_protocol::methods::ScheduleRunRef>,
    /// The session kind ([`SessionMarks::kind`]), kept the same way.
    pub kind: Option<String>,
    /// The bundle a new session was made from ([`SessionMarks::imported_from`]), kept the same
    /// way.
    pub imported_from: Option<imperium_protocol::methods::ImportedFrom>,
    /// A background session that must not give way to the load: a person ran it now, or it
    /// waited out its `max_defer`.
    pub run_now: bool,
    /// The environment the session works in, recorded with it.
    pub environment_id: Option<String>,
    /// Folders the session may use besides its working directory.
    pub folders: Vec<String>,
    /// The file identities of a resumed session's folders, as its record kept them.
    #[doc(hidden)]
    pub root_ids: Vec<crate::files::RecordedRoot>,
    /// Start without a model when none was given and `models.default` is not set: messages
    /// wait until one is chosen. Otherwise a missing model fails the creation.
    pub may_wait_for_model: bool,
    /// Where the session's tools run (its environment's runtime).
    pub runtime: EnvironmentRuntime,
    /// A persistent agent's session of an environment.
    pub persistent: bool,
    /// Compact the conversation when a turn starts over the model's budget.
    pub auto_compact: bool,
    /// The id for a new session (one is made when unset).
    pub id: Option<String>,
    /// Start on git worktrees (environment sessions only), on `worktree_branch` or
    /// `imperium/<session id>`.
    pub worktree: bool,
    /// The caller asked for a worktree by name (`worktree: true`), so a session that would end
    /// up on none (no folder in a git repository) is refused rather than started on the shared
    /// folders. (`worktrees.mode = "off"` still shares them, with a warning.) A per-session default is not required.
    pub worktree_required: bool,
    pub worktree_branch: Option<String>,
    /// Worktrees a resumed session was started on.
    pub worktrees: Vec<SessionWorktree>,
    /// The reasoning effort to start with; `models.effort` when unset.
    pub effort: Option<imperium_api::Effort>,
    /// The permission mode to start in; when unset, `permissions.mode` for sessions people
    /// start, and `default` for unattended ones (background or with pre-approved tools), which
    /// nobody is there to answer for.
    pub permission_mode: Option<imperium_api::PermissionMode>,
    /// Who started the session besides the user (a persistent agent).
    pub started_by: Option<imperium_protocol::initiative::StartedBy>,
    /// A persistent agent: it is offered the initiative tools (`suggest_work`,
    /// `work_digest`) under this agent id.
    pub initiative_agent: Option<String>,
    /// Nobody reads this session's turns although nothing else in the options says so. It is
    /// kept in the session's meta and set again when the session resumes, because the options
    /// that implied it (an auto-fix session's pre-approved tools) are not restored.
    pub unattended: bool,
    /// Every call that is not a read asks, for the session's whole life (`Permissions::cap`):
    /// a session started from text other people wrote. Kept in the session's meta and set
    /// again when it resumes.
    pub capped: bool,
    /// The entry point the session's model calls are counted under in the budgets (`autofix`
    /// for the sessions auto-fix starts), beside its environment and model.
    pub budget_source: Option<String>,
    /// The caller already holds the working-folders lock (a Home session made its folder under
    /// it), so the session must not take it again.
    #[doc(hidden)]
    pub workspaces_locked: bool,
    /// Home's session folder, made by [`DaemonState::create_in_environment`].
    #[doc(hidden)]
    pub home_dir: Option<String>,
    /// The session is in no environment and works in its own scratch folder, as one moved out of
    /// Home does. Recorded, so each start uses the scratch folder where it is then.
    #[doc(hidden)]
    pub own_folder: bool,
    /// The persistent agent of the session's environment whose permission profile binds it: the
    /// agent's own session, and the sessions it starts (which keep the binding after a restart).
    /// The profile only narrows the session.
    pub agent_id: Option<String>,
    /// The profile recorded with a resumed session of an agent, used when the agent is gone.
    #[doc(hidden)]
    pub agent_recorded: Option<imperium_protocol::agents::AgentPermissions>,
    /// Narrow the session to this folder inside its environment's folders (absolute, or
    /// relative to the first folder): its only folder and working directory. Environment
    /// sessions only; not with a worktree.
    pub subfolder: Option<String>,
    /// Mount the session's folders read-only: its file tools never write there, and commands
    /// run only under a tier that can keep them from writing there. Not with a worktree.
    pub read_only: bool,
    /// An evaluation session (`session.eval_create`): its own root model, tools, loop flags and
    /// ceilings, no memory, extensions or project instructions, and not remembered.
    #[doc(hidden)]
    pub eval: Option<EvalSetup>,
}

/// What an evaluation session is made from (`session.eval_create`).
#[derive(Debug, Clone)]
pub struct EvalSetup(pub(crate) Arc<crate::eval::Prepared>);

/// Where a session works: its environment and every folder, the working directory first.
#[derive(Debug, Clone, Default)]
struct Placement {
    environment_id: Option<String>,
    /// The persistent agent whose profile binds the session.
    agent_id: Option<String>,
    folders: Vec<String>,
    persistent: bool,
    worktrees: Vec<SessionWorktree>,
    /// Listed first; recorded in the session's meta file so it survives a restart.
    pinned: bool,
    /// The session's title, once it has one (see [`titles`]); recorded like the pin.
    title: Option<String>,
    /// The user gave the title: a generated one never replaces it.
    title_by_user: bool,
    /// A project agent: like an environment's persistent agent, it runs while the daemon does
    /// and is never archived.
    project_agent: bool,
    /// Branched from another session (`session.branch`); recorded in the meta file.
    branched_from: Option<imperium_protocol::methods::BranchOrigin>,
    /// The files of each repository at the branch point, kept for merging the branch back
    /// (`session.merge`); empty for a session that is not a branch with worktrees of its own.
    branch_base: Vec<crate::merge::BranchBase>,
    /// The comparison a branch belongs to (`session.compare`).
    comparison_id: Option<String>,
    /// The folders are a read-only mount.
    read_only: bool,
    /// Started by a persistent agent (or from one of its suggestions).
    started_by: Option<imperium_protocol::initiative::StartedBy>,
    /// What else the session is; recorded in the meta file.
    marks: SessionMarks,
}

/// State shared by every connection: configuration and the running sessions.
#[derive(Debug)]
pub struct DaemonState {
    /// This state itself, for tasks and tools started where only `&self` is at hand.
    pub(crate) me: Weak<DaemonState>,
    started: Instant,
    paths: Paths,
    settings: RwLock<Arc<Settings>>,
    /// Serialises saves of model settings.
    pub(crate) config_saves: Mutex<()>,
    /// The running language servers.
    pub(crate) lang: crate::lang::LangHost,
    /// Serialises reads and writes of the config change journal (`config_changes`).
    pub(crate) config_journal: Mutex<()>,
    /// The configuration layers the settings were built from, so a save rebuilds them with
    /// only the app file replaced; `None` when the caller gave settings alone.
    config_layers: Mutex<Option<Vec<Layer>>>,
    /// Where API keys and tokens are read from: the OS keychain unless the caller chose another.
    secrets: Arc<dyn SecretStore>,
    /// The warning to show while secrets are in the file fallback; unset otherwise.
    secrets_fallback: std::sync::OnceLock<String>,
    /// The sessions' Ratio state, in the data folder and in `secrets`.
    ratio: crate::ratio_state::RatioState,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Each session's environment and folders, by session id.
    placements: Mutex<HashMap<String, Placement>>,
    /// What each session's root agent runs, as clients see it (`SessionSummary.harness`);
    /// absent: the native loop.
    harness_infos: Mutex<HashMap<String, imperium_protocol::methods::HarnessInfo>>,
    /// The digests of the sessions' caller keys ([`caller_keys`]).
    caller_keys: caller_keys::CallerKeys,
    envelope_approvals: envelopes::EnvelopeApprovals,
    /// The sessions released when idle once their connection is gone ([`release`]).
    releases: release::Releases,
    /// Held by the sweep of a temporary environment across its check and delete, and by a
    /// session start in a temporary environment from the environment's lookup to the session's
    /// registration, so the two cannot interleave.
    temporary_lock: Mutex<()>,
    /// What the evaluation sessions recorded, by session id.
    evals: Mutex<HashMap<String, Arc<crate::eval::EvalRun>>>,
    /// Evaluation sessions may be made over loopback TCP, not only on the local socket.
    eval_tcp: std::sync::atomic::AtomicBool,
    /// An evaluation client over loopback TCP stands in for the user, for tests.
    #[cfg(feature = "testing")]
    eval_as_user_tcp: std::sync::atomic::AtomicBool,
    /// Tests only: this daemon treats every caller as the user's own process. It is a switch of
    /// one daemon, so tests that run side by side in one program do not reach each other's.
    #[cfg(any(test, feature = "testing"))]
    pub(crate) every_caller_is_the_user: std::sync::atomic::AtomicBool,
    environments: Environments,
    /// Set at start when there are model folders, or after the first download.
    local: OnceLock<LocalRuntime>,
    local_start_closed: Mutex<bool>,
    downloads: Downloads,
    bench: Bench,
    /// The session bundles (`session.bundle`).
    pub(crate) bundles: crate::bundle::Bundles,
    /// The latest llama.cpp runtime pack installation (`runtime.install`).
    pub(crate) runtime_install: Mutex<Option<imperium_protocol::methods::RuntimeInstallJob>>,
    /// The latest package-manager update of an external `llama-server`.
    pub(crate) runtime_update: Mutex<Option<imperium_protocol::methods::RuntimeUpdateJob>>,
    /// The Hugging Face Hub to use instead of the one from the environment (for tests).
    hub: OnceLock<imperium_local::hf::Hub>,
    /// The supervised local whisper, created the first time local transcription is used
    /// ([`crate::voice`]).
    speech: std::sync::Mutex<crate::voice::SpeechSlot>,
    pub(crate) media_sidecar: OnceLock<Arc<imperium_local::media_sidecar::MediaSidecar>>,
    pub(crate) media_setup_lock: Arc<tokio::sync::Mutex<()>>,
    /// The speech downloads under way: a model's `<repo>/<file>`, or the server.
    pub(crate) speech_downloads: std::sync::Mutex<std::collections::HashSet<String>>,
    /// One scheduled media job at a time.
    pub(crate) media_job_lock: Arc<tokio::sync::Mutex<()>>,
    /// The `gh` to use instead of the one on the PATH (for tests).
    gh: OnceLock<PathBuf>,
    /// Notifications for every connected client, such as schedule runs.
    announcements: broadcast::Sender<Notification>,
    /// The workflow runs this daemon started.
    pub(crate) workflow_runs: crate::workflow_runs::Runs,
    scheduler: OnceLock<Arc<Scheduler>>,
    approvals: Approvals,
    /// The OS confirmation behind a mod's main-window trust: `None` is the operating system's
    /// own (a debug build raises none); tests inject a stub.
    trust_presence: RwLock<Option<Arc<dyn crate::app_identity::presence::PresenceProvider>>>,
    project_agents: ProjectAgents,
    /// Suggestions and sessions started on persistent agents' initiative.
    initiative: crate::initiative::InitiativeBook,
    pets: OnceLock<Option<Arc<PetEngine>>>,
    devices: Devices,
    /// Remote access through the relay.
    remote: crate::remote::Remote,
    phone_address: OnceLock<std::net::SocketAddr>,
    /// The phone listener's certificate, when it serves TLS (`phone.allow_lan`).
    phone_tls: OnceLock<Arc<crate::tls_listener::TlsServer>>,
    /// The OpenAI-compatible API server for other tools.
    openai: crate::openai::OpenAiApi,
    /// The pull requests sessions are bound to, their cached status and the poller.
    pr_monitor: Arc<crate::pr_monitor::PrMonitor>,
    /// The GitHub access an initiative review reads issues and pull requests with (the one
    /// auto-fix uses); none until it is attached.
    forge: OnceLock<Arc<dyn imperium_github::GitHub>>,
    /// Turns what the daemon sees into quiet, busy, or saturated ([`start_sampling`]).
    monitor: Arc<LoadMonitor>,
    /// A load view to use instead of the monitor (for tests).
    load_override: OnceLock<Arc<dyn LoadView>>,
    /// Briefs of project-agent sessions that were waiting for a quiet machine when the daemon
    /// stopped, until the project agents start and pick them up.
    pending_briefs: Mutex<Vec<PendingBrief>>,
    /// Archived sessions, which no longer run, as lists show them, by session id.
    archived: Mutex<HashMap<String, SessionSummary>>,
    /// Sessions that could not be loaded because their saved conversation cannot be read, by
    /// id, as lists show them: with the reason and what the user may do about it.
    unloadable: Mutex<HashMap<String, SessionSummary>>,
    /// The sessions being moved to another project ([`move_session`]).
    moving: Mutex<HashSet<String>>,
    /// Archived sessions whose worktrees are queued for removal or being removed, and the one
    /// worker that does it.
    worktree_cleanups: Mutex<archive::Cleanups>,
    /// Who holds the daemon open, and whether it exits when nothing does.
    lifetime: Arc<crate::lifetime::Lifetime>,
    /// Signalled when a client asks the daemon to stop.
    shutdown: tokio::sync::Notify,
    /// What `mcp.test` last learned about each connector.
    connectors: crate::connectors::StatusCache,
    /// Imperium Cloud: sign-ins in progress, the notice reader, queued revocations.
    cloud: crate::cloud::Cloud,
    /// Model download suggestions offered to sessions.
    suggestions: Suggestions,
    /// Runs processes for remote runtimes; a fake in tests.
    runner: OnceLock<Arc<dyn Runner>>,
    /// Machine usage for `system.resources` and its watchers.
    resources: Arc<crate::resources::ResourceMonitor>,
    /// Global and environment permission rules as running sessions see them, and the global
    /// path grants.
    permissions: crate::permissions::PermissionStore,
    /// The notice naming saved allow rules that are not applied because they would run any code,
    /// until the first session started after load shows it.
    over_broad_notice: Mutex<Option<String>>,
    /// The models `auto` may be the default with, when a test names its own.
    passed_models: Mutex<Option<Arc<[imperium_engine::PassedModel]>>>,
    /// How an unset `isolation.tier` is resolved ([`DaemonState::resolve_isolation_default`]),
    /// what the probe found (it runs once), and why the default fell back to `policy`.
    isolation_probe: OnceLock<isolation::OsTierProbe>,
    isolation_probed: OnceLock<Result<(), imperium_tools::OsTierUnavailable>>,
    isolation_fallback: Mutex<Option<imperium_tools::OsTierUnavailable>>,
    /// Budgets and the usage ledger they count.
    budgets: crate::budgets::BudgetBook,
    /// The session search index, opened on first use.
    session_index: OnceLock<Arc<imperium_memory::sessions::SessionIndex>>,
    /// What calls to each model measured, for model cards.
    measurements: model_awareness::Measurements,
    /// Model card vectors for `list_models` searches by meaning.
    model_cards: imperium_memory::models::CardIndex,
    /// Each running session's checkpoints, when it records them.
    checkpoints: Mutex<HashMap<String, Arc<crate::checkpoints::SessionCheckpoints>>>,
    /// Budget stops the person approved, by session, budget, and window.
    budget_confirmed: Mutex<HashSet<String>>,
    /// Test hook: the day session gates count as today (`None`: the local date).
    #[cfg(any(test, feature = "testing"))]
    budget_day: Mutex<Option<chrono::NaiveDate>>,
    /// Each running session's browser, for the user to take over and drive.
    browsers: Mutex<HashMap<String, BrowserSetup>>,
    /// The one browser service: a process per profile, a context per session. Made when the
    /// first session asks for a browser; new browser settings reconfigure it (its browsers end).
    browser_service: Mutex<Option<Arc<BrowserService>>>,
    /// The loopback ports each session's browser may reach: that session's running preview's
    /// server, and no other session's. Shared by the browser service and every session's
    /// preview tools, each of which takes its own session's set.
    preview_ports: imperium_web::browser::SessionPorts,
    /// Test hook: make `session.compare` fail after creating this many branches (0: never).
    compare_fault: std::sync::atomic::AtomicUsize,
    /// Serialises moves of the environments' working folders.
    workspaces_lock: Mutex<()>,
    /// Held across every read-modify-write of a session's `.meta.json`, and its delete, so a
    /// writer never puts back a record changed since it read it (a title written from a read
    /// taken before an archive would drop `archived`). The innermost lock: taken last, and no
    /// other lock is taken while it is held.
    meta_lock: Mutex<()>,
    /// Why the working folders are not where the configuration says (a move that failed at start).
    workspaces_warning: Mutex<Option<String>>,
    /// The desktop app's terminals ([`crate::terminal`]).
    terminals: crate::terminal::TerminalService,
    /// The file pane's roots and open directory handles ([`crate::files`]).
    pub(crate) files: Arc<crate::files::FileService>,
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error("project folder {0}: {1}")]
    Project(String, std::io::Error),
    #[error(transparent)]
    Environment(#[from] EnvironmentError),
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("could not start the session: {0}")]
    Start(String),
    #[error("the environment's runtime: {0}")]
    Runtime(String),
    #[error("could not start on a worktree: {0}")]
    Worktree(String),
    /// A run's Ratio harness (`imperium run --harness`) is off or does not resolve.
    #[error("{0}")]
    Harness(String),
    /// The daemon runs as a server (`daemon.server`) and the session needs this feature (one of
    /// `imperium_protocol::jsonrpc::server_features`): commands in containers.
    #[error("unavailable on a server (daemon.server): {0}")]
    UnavailableOnServer(&'static str),
}

impl DaemonState {
    /// `local` is the local model runtime, when `models.folders` are configured
    /// ([`LocalRuntime::start`]). Secrets are held in memory for the life of this state, for tests:
    /// the daemon passes the user's own store to [`DaemonState::with_secrets`], and nothing that
    /// runs in a folder of its own may leave entries behind in the user's keychain.
    pub fn new(paths: Paths, settings: Settings, local: Option<LocalRuntime>) -> Arc<Self> {
        DaemonState::with_secrets(
            paths,
            settings,
            local,
            Arc::new(imperium_config::MemorySecrets::new()),
        )
    }

    /// Records, once at start, that secrets are in the file fallback; the handshake says so.
    pub fn set_secrets_fallback(&self, warning: String) {
        let _ = self.secrets_fallback.set(warning);
    }

    pub fn secrets_fallback(&self) -> Option<String> {
        self.secrets_fallback.get().cloned()
    }

    /// Like [`DaemonState::new`], reading every secret from `secrets`.
    pub fn with_secrets(
        paths: Paths,
        settings: Settings,
        local: Option<LocalRuntime>,
        secrets: Arc<dyn SecretStore>,
    ) -> Arc<Self> {
        let mut settings = settings;
        imperium_config::apply_team_file(paths.config_dir(), &mut settings);
        protect_extension_dirs(&paths, &settings);
        hide_credentials_from_os_tier(&paths, &settings);
        let devices = Devices::load(paths.data_dir().join("devices.json"));
        let monitor = Arc::new(LoadMonitor::new(settings.load.clone()));
        let environments = Environments::load(paths.data_dir().join("environments.json"));
        let suggest = settings.models.suggest_downloads;
        let permissions = crate::permissions::PermissionStore::new(&settings.permissions);
        // Saved allow rules that would run any code are not applied, and named once for the
        // user to review (the first session started shows the notice).
        let over_broad_notice = crate::permissions::over_broad_rules_notice(
            &settings.permissions.rules,
            &paths.user_config_file(),
            &environments.list(),
            &paths.data_dir().join("environments.json"),
        );
        // So are the rules the stricter precedence now overrules.
        let precedence = crate::permissions::precedence_notice(
            &settings.permissions.rules,
            &environments.list(),
        );
        let over_broad_notice = match (over_broad_notice, precedence) {
            (Some(first), Some(second)) => Some(format!("{first}\n\n{second}")),
            (first, second) => first.or(second),
        };
        let budgets = crate::budgets::BudgetBook::load(
            paths.data_dir().join("usage.json"),
            settings.budgets.clone(),
        );
        let initiative =
            crate::initiative::InitiativeBook::load(paths.data_dir().join("initiative.json"));
        let approvals = Approvals::load(paths.data_dir());
        let cloud =
            crate::cloud::Cloud::new(imperium_config::CloudSecrets::new(Arc::clone(&secrets)));
        let ratio = crate::ratio_state::RatioState::new(paths.data_dir(), Arc::clone(&secrets));
        let state = Arc::new_cyclic(|me| DaemonState {
            me: me.clone(),
            started: Instant::now(),
            paths,
            settings: RwLock::new(Arc::new(settings)),
            config_saves: Mutex::new(()),
            lang: crate::lang::LangHost::default(),
            config_journal: Mutex::new(()),
            config_layers: Mutex::new(None),
            ratio,
            secrets,
            secrets_fallback: Default::default(),
            sessions: Mutex::new(HashMap::new()),
            placements: Mutex::new(HashMap::new()),
            harness_infos: Mutex::new(HashMap::new()),
            caller_keys: caller_keys::CallerKeys::default(),
            envelope_approvals: envelopes::EnvelopeApprovals::default(),
            releases: release::Releases::default(),
            temporary_lock: Mutex::new(()),
            evals: Mutex::new(HashMap::new()),
            eval_tcp: std::sync::atomic::AtomicBool::new(false),
            #[cfg(feature = "testing")]
            eval_as_user_tcp: std::sync::atomic::AtomicBool::new(false),
            #[cfg(any(test, feature = "testing"))]
            every_caller_is_the_user: std::sync::atomic::AtomicBool::new(false),
            environments,
            local: local.map(OnceLock::from).unwrap_or_default(),
            local_start_closed: Mutex::default(),
            downloads: Downloads::default(),
            bench: Bench::default(),
            bundles: crate::bundle::Bundles::default(),
            runtime_install: Mutex::new(None),
            runtime_update: Mutex::new(None),
            hub: OnceLock::new(),
            speech: Default::default(),
            media_sidecar: OnceLock::new(),
            media_setup_lock: Default::default(),
            speech_downloads: Default::default(),
            media_job_lock: Default::default(),
            gh: OnceLock::new(),
            announcements: broadcast::channel(256).0,
            workflow_runs: Default::default(),
            scheduler: OnceLock::new(),
            approvals,
            trust_presence: RwLock::new(None),
            project_agents: ProjectAgents::default(),
            initiative,
            pets: OnceLock::new(),
            devices,
            remote: crate::remote::Remote::default(),
            phone_address: OnceLock::new(),
            phone_tls: OnceLock::new(),
            openai: crate::openai::OpenAiApi::default(),
            pr_monitor: Arc::default(),
            forge: OnceLock::new(),
            monitor,
            load_override: OnceLock::new(),
            pending_briefs: Mutex::new(Vec::new()),
            archived: Mutex::new(HashMap::new()),
            unloadable: Mutex::new(HashMap::new()),
            moving: Mutex::new(HashSet::new()),
            worktree_cleanups: Mutex::new(archive::Cleanups::default()),
            lifetime: crate::lifetime::Lifetime::new(),
            shutdown: tokio::sync::Notify::new(),
            connectors: crate::connectors::StatusCache::default(),
            cloud,
            suggestions: Suggestions::new(suggest),
            runner: OnceLock::new(),
            resources: Arc::default(),
            permissions,
            over_broad_notice: Mutex::new(over_broad_notice),
            passed_models: Mutex::new(None),
            isolation_probe: OnceLock::new(),
            isolation_probed: OnceLock::new(),
            isolation_fallback: Mutex::new(None),
            budgets,
            session_index: OnceLock::new(),
            measurements: model_awareness::Measurements::default(),
            model_cards: imperium_memory::models::CardIndex::new(),
            checkpoints: Mutex::new(HashMap::new()),
            budget_confirmed: Mutex::new(HashSet::new()),
            #[cfg(any(test, feature = "testing"))]
            budget_day: Mutex::new(None),
            browsers: Mutex::new(HashMap::new()),
            browser_service: Mutex::new(None),
            preview_ports: imperium_web::browser::SessionPorts::default(),
            compare_fault: std::sync::atomic::AtomicUsize::new(0),
            workspaces_lock: Mutex::new(()),
            meta_lock: Mutex::new(()),
            workspaces_warning: Mutex::new(None),
            terminals: crate::terminal::TerminalService::default(),
            files: Arc::default(),
        });
        state.finish_startup();
        state
    }

    /// The wiring a freshly built state needs before it is handed out: the load view, the
    /// resource-limit announcements, the guarded environment folders and the local runtime's hooks.
    fn finish_startup(self: &Arc<Self>) {
        let state = self;
        state.apply_load_view();
        // A cap that stops a command is told to every client (`resource.limited`).
        crate::limits::connect(state.announcements.clone());
        // After a restart the folders environments add are guarded from the start, not only once
        // a session in each has loaded.
        state.guard_environment_plugin_folders();
        if let Some(local) = state.local.get() {
            // The watchdog asks it to unload idle models when memory runs low.
            crate::watchdog::connect_models(&local.supervisor);
            local.set_runtime_hooks(crate::llama_runtime::Hooks::new(state));
            if tokio::runtime::Handle::try_current().is_ok() {
                state.announce_swaps(local);
                state.announce_moves(local);
            }
        }
    }
}
