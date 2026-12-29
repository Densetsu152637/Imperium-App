//! Imperium's data locations, layered configuration, and keychain secrets.
//!
//! Configuration is assembled from layers, later ones overriding earlier ones key by key:
//! built-in defaults, the user's `config.toml`, the desktop app's `models.toml`, then
//! `IMPERIUM_<SECTION>__<KEY>` environment variables. A project's `.imperium/config.toml` is not
//! a layer: it belongs to the repository, so it is read only through [`EnvironmentConfig`],
//! which can narrow the settings and never widen them.
//! Every value remembers which layer set it, for `imperium config explain`.
//!
//! A session's settings add one more step: an environment's own `.imperium/config.toml` is
//! checked against the user's settings and can only narrow them ([`EnvironmentConfig`]).

#![warn(unreachable_pub)]

mod auto_mode;
/// Start at login.
pub mod autostart;
mod budgets;
mod build_profile;
mod cloud_endpoint;
mod desktop_servers;
mod endpoints;
mod environment;
pub mod hook_approvals;
mod layers;
mod limits;
mod local_models;
mod marketplaces;
mod mcp_servers;
mod paths;
mod permissions;
mod ratio_keys;
mod registry;
pub mod repository_trust;
mod sealed;
mod secret_owners;
mod secrets;
mod secrets_bounded;
mod secrets_dir;
mod secrets_file;
mod secrets_limited;
mod settings;

pub mod ssh_server;

pub use auto_mode::{AutoClassifier, AutoModeLists, LIST_DEFAULTS, auto_rule_name};
pub use budgets::{
    Budget, BudgetAction, BudgetScope, BudgetSettings, BudgetWindow, DEFAULT_THRESHOLDS, SOURCES,
    WeekStart, save_budgets,
};
pub use build_profile::BuildProfile;
pub use cloud_endpoint::{
    IMPERIUM_ENDPOINT, IMPERIUM_KIND, endpoint_key_secret, is_imperium_kind,
    remove_imperium_endpoint, save_catalog_entry, save_imperium_endpoint,
};
pub use endpoints::{save_endpoint, valid_endpoint_id};
pub use environment::{
    ENVIRONMENT_CONFIG_FILES, EnvironmentConfig, EnvironmentSettings, RepoSuggestions,
    RepositoryPermissions, RepositoryRule, SuggestedMarketplace, SuggestedPlugin,
};
pub use layers::{
    Config, ConfigError, Explained, Layer, Source, key_parts, load, load_layers, local_model_key,
    replace_app_layer,
};
pub use limits::{
    Cap, ClassCaps, ClassLimits, Effective, EnvironmentLimits, GroupCaps, GroupLimits, LimitMode,
    LimitsSettings, LimitsStatus, MIN_CPU_PERCENT, MIN_MEMORY_MB, MIN_PROCESSES, McpLimits,
    ModelLimits, NamedLimits, WatchdogLimits, physical_memory, ram_for, size as limits_size,
    status_file as limits_status_file, without_units,
};
pub use local_models::{
    CACHE_TYPES, CPU_LANE_MAX_WAIT_S, CPU_LANE_SLOTS, ContextLimit, CpuMoeLayers, DEFAULT_SLOTS,
    DraftLaunch, INITIAL_POOL_TOKENS, LaneRow, LocalModelSettings, MAX_ALIAS_CHARS, MAX_CARD_CHARS,
    MAX_SLOTS, ModelLaunch, MoeContextPolicy, NO_CONTEXT_LIMIT, REFUSALS_REMOVED_WORDS,
    TableOverride, check_alias, check_card, check_launch, check_local_model, refusals_removed,
};
pub use marketplaces::{
    remove_marketplace, save_marketplace, set_marketplace_enabled, valid_marketplace_name,
};
pub use mcp_servers::{
    MAX_SERVER_NAME, remove_mcp_server, save_mcp_server, save_mcp_server_preserving_limits,
    set_mcp_server_enabled, valid_server_name,
};
pub use paths::{Paths, PathsError, SOCKET_DIR_ENDPOINT, SOCKET_FILE, system_machine_dir};
pub use permissions::{
    AutoPermissionSettings, PermissionSettings, save_permission_lists, save_permissions,
};
pub use ratio_keys::ratio_key_names;
pub use registry::set_eval_suite_pins;
pub use registry::{
    LegacyWorktreeDir, NEVER_SYNC_ROOTS, RuleSpelling, SETTINGS, SYNC_UNITS, SetError, SettingDef,
    SettingKind, SettingState, SyncChange, SyncClass, SyncRule, SyncScope, SyncUnit, describe,
    describe_key, migrate_local_switch, migrate_runtime_name, move_legacy_worktree_dir,
    set_user_setting, set_user_settings, setting, sync_class, sync_direction, sync_unit, team_unit,
};
pub use sealed::{open_sealed, seal, write_sealed_file};
mod push_seal;
pub use desktop_servers::desktop_server_secret;
pub use push_seal::{PushTitle, open_push, seal_push};
pub use secret_owners::{
    CLOUD_KEY_SECRET, RESERVED_SECRET_PREFIX, SecretUser, cloud_secret, connector_owns,
    foreign_reference, reserved_secret,
};
pub use secrets::{
    CloudSecret, CloudSecrets, KeychainSecrets, MemorySecrets, SecretError, SecretName,
    SecretStore, UnavailableSecrets, Unguarded, delete_secret, load_secret, store_secret,
};
pub use secrets_bounded::{BoundedSecrets, KEYCHAIN_CALL_TIMEOUT, KEYCHAIN_RETRY_AFTER};
pub use secrets_dir::{DirectorySecrets, MAX_SECRET_FILE_BYTES};
pub use secrets_file::{
    AutoSecrets, FileSecrets, KeySource, MigrationReport, PASSPHRASE_FILE_ENV, SecretBackend,
    directory_backend_recorded, forget_directory_backend, record_directory_backend,
};
pub use secrets_limited::LimitedSecrets;
pub use settings::CONTAINER_TIER_ON_SERVER;
pub use settings::{AFTERBURNER_DEFAULT_PATH, GPU_PROFILE_SLOTS, GpuBackend, GpuSettings};
pub use settings::{
    ActionSettings, AgentSettings, ApiSettings, AttachmentSettings, AutofixSettings,
    CURSUS_DEFAULT_CONTEXT, CURSUS_ENDPOINT, Capability, CatalogEntry, CommitCoauthors,
    ConditionSettings, ContextSettings, CursusSettings, DaemonSettings, ESCALATION_KINDS,
    ESCALATION_MAX_THRESHOLD, EffectiveWorktreeLocation, EndpointSettings, Enforce,
    EscalationSettings, ExtensionSettings, FilesSettings, GithubSettings, GithubWatch,
    HardwareSettings, HarnessMode, HarnessSettings, HookSettings, ImageSettings,
    InitiativeSettings, IsolationSettings, KnowledgeSettings, LLAMACPP_ENDPOINT, LOCAL_ENDPOINTS,
    ListModelsScope, LlamaCppSettings, LoadSettings, LocalModelsSettings, LocalWhisperSettings,
    Location, MarketplaceSettings, McpServerSettings, McpSettings, MediaServiceSettings,
    MediaSettings, MemorySettings, MemoryWrite, ModelPlacement, ModelSettings,
    OFFICIAL_MARKETPLACE, OFFICIAL_MARKETPLACE_SOURCE, OpenAiApiSettings, PetSettings,
    PhoneSettings, PluginSettings, PolicySettings, Preference, ProjectSettings, ProviderTools,
    RatioAuthored, RatioContainedBudget, RatioLimits, RatioSecrets, RatioSettings, RatioTrust,
    ResumeSettings, RoutingRule, RoutingSettings, RuntimeSettings, ScheduleSettings, SecretRef,
    SessionSearchScope, SessionSettings, Settings, TerminalSettings, Tier, TriggerSettings,
    VLLM_ENDPOINT, VllmSettings, VoiceSettings, VoiceStrength, VoiceTranscription, WebSettings,
    WorkflowSettings, WorkspacesSettings, WorktreeCleanup, WorktreeLocation, WorktreeMode,
    WorktreeSettings, WritePolicy, default_workspaces_root, is_local_endpoint, moves_listener,
    same_marketplace_source,
};
pub use settings::{
    BrowserCookies, BrowserSettings, CasToolSettings, EvalSettings, EvalSuitePins,
    HandoverSettings, LOOKUP_SERVER_DEFAULT, McpBuiltinSettings, McpLookupSettings,
    MediaSidecarSettings, PlanApproval, PlanSettings, ToolsSettings, UpdateChannel, UpdateSettings,
    VideoSettings,
};
pub use settings::{
    EditorLangSettings, EditorLanguageSettings, EditorServerSettings, EditorSettings,
    HardwareLockMode, LintOn, MemoryConsolidate, OnSave, PoolAvailability, PoolCountsAsLocal,
    PoolDispatchSettings, PoolGpuUse, PoolSettings, PoolWorkerSettings, PoolWriters,
    ProfileSettings, RustCheck, SchedulerSettings, SemanticHighlighting, VoiceEngine,
    VoiceInputMode, VoiceInputSettings, VoiceSpeakSettings, WorkflowTriggers,
};
pub use settings::{
    GITHUB_TOKEN_SECRET, GithubTokenSource, REMOTE_TOKEN_SECRET, RemoteSettings, RemoteTlsInfo,
    RemoteTlsSettings, SecretsSettings, SecretsStore,
};
pub use settings::{
    LocalSearchSettings, check_local_search_engines, default_local_search_engines,
    local_search_engines,
};
pub use settings::{SuggestionCandidate, check_llama_server, default_suggestions, is_local_spec};

mod sync_write;
pub use settings::MemoryBranchWrites;
pub use settings::MemoryCloud;
mod relay_endpoint;
pub use relay_endpoint::{CLOUD_HOST, DEFAULT_RELAY_HOST};
mod team_overlay;
pub use sync_write::{read_user_document, sync_row_id, sync_rule_id, write_sync_entry};
pub use team_overlay::{
    TEAM_PREVIOUS_FILE, TeamAccepted, TeamChange, TeamCopy, TeamMark, TeamOutcome, TeamRuleState,
    apply_team, apply_team_file, classify_entry, is_rule_list, merged_entry, team_explain,
    team_rules, team_warnings, unit_entries,
};
