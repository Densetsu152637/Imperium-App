//! `[scheduler]`, `[profile]`, `[pool]`, `[editor]`, `[plan]`, `[update]`, `[browser]`,
//! `[handover]`, `[tools]` and `[eval]`. Declarations: the features that read them own their
//! behaviour, and an unset table is the safe default.

use super::*;

/// How the daemon takes part in machine-wide hardware leases.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareLockMode {
    #[default]
    Auto,
    Off,
    /// Read other programs' leases, take none.
    Read,
    /// Read and take leases.
    Lease,
}

/// `[scheduler]`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct SchedulerSettings {
    pub hardware_lock: HardwareLockMode,
    /// Scheduled runs at once, 1 to 32.
    pub max_running: u32,
    /// Do not disturb: every due run is deferred.
    pub dnd: bool,
    /// How long a run waits for an answer from the user before it stops, such as `24h`.
    pub pause_limit: String,
    /// The highest cost budget, in US dollars, a task an agent creates or changes may name.
    pub agent_max_budget_usd: f64,
}

impl Default for SchedulerSettings {
    fn default() -> Self {
        Self {
            hardware_lock: HardwareLockMode::default(),
            max_running: 2,
            dnd: false,
            pause_limit: "24h".into(),
            agent_max_budget_usd: 1.0,
        }
    }
}

/// Whether an agent's plan waits for the user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanApproval {
    #[default]
    Auto,
    Review,
}

/// `[plan]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PlanSettings {
    pub approval: PlanApproval,
}

/// Which releases an update takes. Any other value is refused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Experimental,
}

/// `[update]`: shared by `imperium update` and the desktop updater.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub channel: UpdateChannel,
}

/// Which cookie store the browser tools use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserCookies {
    Off,
    /// One store for every attended session.
    #[default]
    Shared,
    PerSession,
}

/// `[browser]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct BrowserSettings {
    /// Only the user's own config.toml and the environment set it.
    pub cookies: BrowserCookies,
    /// Console, network and eval tools, for sessions started afterwards. Only the user's own
    /// config.toml and the environment set it.
    pub diagnostics: bool,
    /// Sites the browser tools refuse.
    pub blocked_sites: Vec<String>,
}

/// `[handover]`: taking over conversations from the user's other computers. Only the user's own
/// config.toml and the environment set it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct HandoverSettings {
    /// Whether this computer takes hand-overs.
    pub accept: bool,
    /// The second copy of the ownership marker, outside the data folder.
    pub marker_file: Option<PathBuf>,
    /// Whether project files travel with a hand-over, apart from the conversation. Off until
    /// reviewed.
    pub files: bool,
}

/// `[tools.cas]`: the computer algebra tool.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct CasToolSettings {
    pub enabled: bool,
}

impl Default for CasToolSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// `[tools]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ToolsSettings {
    pub cas: CasToolSettings,
}

/// `[eval.suites.<name>]`: the SHA-256 pins the user recorded on importing a suite.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EvalSuitePins {
    pub suite_sha256: String,
    pub split_sha256: String,
    pub canary_sha256: String,
}

/// `[eval]`: evaluation before a promotion.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EvalSettings {
    /// Tokens one evaluation may use before it stops.
    pub token_ceiling: u64,
    /// Only the user's own config.toml and the environment set them.
    pub suites: BTreeMap<String, EvalSuitePins>,
}

impl Default for EvalSettings {
    fn default() -> Self {
        Self {
            token_ceiling: 1_000_000,
            suites: BTreeMap::new(),
        }
    }
}

/// `[profile]`: the new names of `harness.select` and `harness.offered` (unset keeps the
/// `[harness]` value), and which profiles other devices may choose. Only the user's own
/// config.toml and the environment set it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ProfileSettings {
    pub select: Option<String>,
    pub offered: Option<Vec<String>>,
    /// The profiles a paired phone or another computer may choose for a new session: `shipped`
    /// (the packages that came with the app, not replaced by a folder of the user's), qualified
    /// names and source prefixes. Empty accepts none.
    pub remote: Vec<String>,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            select: None,
            offered: None,
            remote: vec!["shipped".into()],
        }
    }
}

/// Which pool workers count as this machine for a conversation confined to `local`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolCountsAsLocal {
    #[default]
    Never,
    Lan,
}

/// Whether subagents that write may be placed on a pool worker.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolWriters {
    /// The dispatch preview asks once per subagent.
    #[default]
    Ask,
    Never,
}

/// `[pool.dispatch]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PoolDispatchSettings {
    /// Place read-only subagents on pool workers without being asked to.
    pub auto: bool,
    pub writers: PoolWriters,
}

/// When a worker offers itself to the pool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolAvailability {
    #[default]
    IdleOrAway,
    Away,
    Always,
}

/// What pool work does while the user's own programs use the GPU.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolGpuUse {
    #[default]
    Pause,
    Share,
}

/// `[pool.worker]`: limits of this machine as a pool worker. Turning worker mode on is not a
/// setting.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PoolWorkerSettings {
    /// The address of the pool listener; unset opens none. Only config.toml sets it.
    pub listen: Option<String>,
    /// Allow a non-loopback `listen` address. Only config.toml sets it.
    pub allow_lan: bool,
    /// Models offered to the pool; empty offers every local model.
    pub models: Vec<String>,
    pub max_concurrent: u32,
    pub max_upload_mb: u64,
    pub cache_max_mb: u64,
    pub lease_s: u64,
    pub orphan_s: u64,
    pub walk_timeout_s: u64,
    pub when: PoolAvailability,
    pub idle_s: u64,
    pub away_s: u64,
    pub yield_s: u64,
    pub gpu: PoolGpuUse,
    pub on_battery: bool,
    /// Optional hours of availability, such as `22:00-07:00`; empty is any hour.
    pub hours: String,
}

impl Default for PoolWorkerSettings {
    fn default() -> Self {
        Self {
            listen: None,
            allow_lan: false,
            models: Vec::new(),
            max_concurrent: 2,
            max_upload_mb: 512,
            cache_max_mb: 4096,
            lease_s: 30,
            orphan_s: 600,
            walk_timeout_s: 120,
            when: PoolAvailability::IdleOrAway,
            idle_s: 300,
            away_s: 900,
            yield_s: 120,
            gpu: PoolGpuUse::Pause,
            on_battery: false,
            hours: String::new(),
        }
    }
}

/// `[pool]`: the user's other machines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PoolSettings {
    pub counts_as_local: PoolCountsAsLocal,
    pub dispatch: PoolDispatchSettings,
    pub worker: PoolWorkerSettings,
}

/// When the editor runs a fix or a format as part of a save.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnSave {
    #[default]
    Off,
    /// Saves the user makes.
    Explicit,
    /// Auto saves too.
    Always,
}

/// When the language server is sent what was typed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LintOn {
    /// When typing pauses.
    #[default]
    Type,
    Save,
}

/// What the Rust language server runs for compiler diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RustCheck {
    #[default]
    Check,
    Clippy,
}

/// Whether the editor colours by the server's semantic tokens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticHighlighting {
    /// When the theme asks for it.
    #[default]
    Theme,
    On,
    Off,
}

/// `[editor.lang.<language>]`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EditorLanguageSettings {
    pub format_on_save: OnSave,
    pub fix_on_save: OnSave,
    pub lint_on: LintOn,
    /// Rust only.
    pub check: RustCheck,
}

/// `[editor.lang.servers.<id>]`: a language server added or overridden. It names a program, so
/// only the user's config.toml sets it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EditorServerSettings {
    pub command: Option<String>,
    pub args: Vec<String>,
    pub languages: Vec<String>,
    pub enabled: Option<bool>,
}

/// The languages the desktop editor keeps settings for (`languageOf` in its
/// `editor/lang/server.ts`); each has its rows in the settings table, where the editor reads them.
const EDITOR_LANGUAGES: [&str; 5] = ["cpp", "go", "python", "rust", "typescript"];

/// `[editor.lang]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EditorLangSettings {
    /// Allow language servers.
    pub enabled: bool,
    /// Most servers running at once.
    pub max_servers: u32,
    pub servers: BTreeMap<String, EditorServerSettings>,
    /// Every other table, by language name.
    #[serde(flatten)]
    pub languages: BTreeMap<String, EditorLanguageSettings>,
}

impl Default for EditorLangSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_servers: 4,
            servers: BTreeMap::new(),
            languages: EDITOR_LANGUAGES
                .iter()
                .map(|language| ((*language).to_owned(), EditorLanguageSettings::default()))
                .collect(),
        }
    }
}

/// `[editor]`: the desktop app's editor.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EditorSettings {
    pub lang: EditorLangSettings,
    pub semantic_highlighting: SemanticHighlighting,
}
