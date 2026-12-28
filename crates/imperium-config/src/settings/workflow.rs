use super::*;

/// `[initiative]`: limits for the initiative of environments' persistent agents. Each
/// environment chooses `off`, `suggest` or `act` for its own agent; these say how often the
/// agent looks, when it counts the environment as idle, and what `act` may start.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct InitiativeSettings {
    /// Minutes between an agent's reviews of its environment.
    pub review_every_min: u64,
    /// Minutes an environment must have had no activity in the user's sessions before its agent
    /// takes initiative (a session working or waiting on the user counts as active).
    pub idle_min: u64,
    /// Hours between work-left digests (a reminder of the roadmap or plan items and unfinished
    /// sessions); 0 turns digests off.
    pub digest_every_hours: u64,
    /// Suggestions one review may make.
    pub max_suggestions: u32,
    /// Sessions an agent in `act` mode may start per day, and at once.
    pub max_sessions_per_day: u32,
    pub max_concurrent: u32,
    /// Seconds between the daemon's looks at whether any agent is due (it does nothing in
    /// between).
    pub poll_s: u64,
    /// Seconds a review may take before the agent is stopped.
    pub review_timeout_s: u64,
    /// Whether a review is shown the open issues and pull requests of the environment's GitHub
    /// repositories (read with the daemon's GitHub access; their text is untrusted).
    pub read_forge: bool,
    /// Most issues and pull requests a review is shown, from all the environment's repositories.
    pub forge_max_items: u32,
    /// Minutes a permission request or question of an unattended turn waits before it is
    /// denied, unless the agent sets its own time; 0 never expires it.
    pub request_expiry_min: u64,
    /// Most characters of an agent's notes; 0 gives no notes tool and no notes text.
    pub notes_max_chars: u32,
    /// Reviews of different agents that may run side by side.
    pub max_parallel_reviews: u32,
    /// Keep the computer awake while an agent turn or review runs.
    pub keep_awake: bool,
}

impl Default for InitiativeSettings {
    fn default() -> Self {
        InitiativeSettings {
            review_every_min: 240,
            idle_min: 10,
            digest_every_hours: 24,
            max_suggestions: 5,
            max_sessions_per_day: 2,
            max_concurrent: 1,
            poll_s: 60,
            review_timeout_s: 1800,
            read_forge: true,
            forge_max_items: 15,
            request_expiry_min: 30,
            notes_max_chars: 4000,
            max_parallel_reviews: 1,
            keep_awake: false,
        }
    }
}

/// One `[[projects]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProjectSettings {
    /// The project folder. Set this or `environment`.
    #[serde(default)]
    pub path: PathBuf,
    /// An environment, by id or name, to attach the project agent to instead of a folder: the
    /// agent and the sessions it starts work in the environment (all its folders, its
    /// permissions, its own configuration file).
    #[serde(default)]
    pub environment: Option<String>,
    /// Run a project agent for this project while the daemon runs (off by default).
    #[serde(default)]
    pub agent: bool,
    /// Model for the agent itself; defaults to `models.default`.
    #[serde(default)]
    pub agent_model: Option<String>,
    /// Sessions the agent may have running at once.
    #[serde(default = "default_max_sessions")]
    pub max_sessions: usize,
    /// Sessions the agent may start per day.
    #[serde(default = "default_max_sessions_per_day")]
    pub max_sessions_per_day: u32,
    /// Hold the agent's sessions back until the machine is quiet (default on), for at most
    /// `max_defer`.
    #[serde(default = "enabled")]
    pub prefer_quiet: bool,
    /// Longest the agent's sessions wait for a quiet machine, such as `90m` or `2h` (default
    /// 2 h); after that they run anyway.
    #[serde(default)]
    pub max_defer: Option<String>,
}

fn default_max_sessions() -> usize {
    2
}

fn default_max_sessions_per_day() -> u32 {
    20
}

/// One `[[schedules]]` entry.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ScheduleSettings {
    pub id: String,
    #[serde(default = "enabled")]
    pub enabled: bool,
    pub trigger: TriggerSettings,
    pub action: ActionSettings,
    /// `run_once_on_wake` (default) or `skip`.
    #[serde(default)]
    pub missed: Option<String>,
    /// `skip` (default): do not start a run while the previous one is going; `allow`.
    #[serde(default)]
    pub overlap: Option<String>,
    /// `os` shows a system notification when a run finishes.
    #[serde(default)]
    pub notify: Vec<String>,
    /// Hold a run back until the machine is quiet, for at most `max_defer`, then run anyway.
    #[serde(default)]
    pub prefer_quiet: bool,
    /// Longest a `prefer_quiet` run waits for a quiet machine, such as `90m` or `2h` (default
    /// 2 h).
    #[serde(default)]
    pub max_defer: Option<String>,
    /// Conditions that must hold for a run to start.
    #[serde(default)]
    pub conditions: ConditionSettings,
}

/// What must be true for a scheduled run to start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct ConditionSettings {
    /// Wait for a quiet machine however long it takes (unlike `prefer_quiet`, which gives up
    /// after `max_defer`). A person can still start the run from a client.
    #[serde(default)]
    pub when_quiet: bool,
}

/// Exactly one of `cron` (five fields, local time), `every` (`30m`), or `at` (a local time).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct TriggerSettings {
    #[serde(default)]
    pub cron: Option<String>,
    #[serde(default)]
    pub every: Option<String>,
    #[serde(default)]
    pub at: Option<String>,
}

/// The workflow a `[[schedules]]` entry runs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledWorkflowSettings {
    /// A shipped `std` package or one of your own, not a project's.
    pub name: String,
    #[serde(default)]
    pub args: Option<serde_json::Value>,
    #[serde(default)]
    pub max_agents: Option<u32>,
    #[serde(default)]
    pub hosted_strong: bool,
}

/// A prompt for a new session in `project`, or a shell command run there.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ActionSettings {
    /// A workflow to run in `environment`, in place of `prompt`, `command` and `agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<ScheduledWorkflowSettings>,
    /// The folder the action works in. Set this or `environment`.
    #[serde(default)]
    pub project: PathBuf,
    /// An environment, by id or name, to run the action in instead of a folder: a prompt starts
    /// a session there (all its folders, its permissions, its own configuration file), a
    /// command runs in its first folder, and an agent message wakes its agents.
    #[serde(default)]
    pub environment: Option<String>,
    /// With `environment` and `agent`: the one persistent agent of the environment (by name
    /// or id) that gets the message; without it, all of the environment's agents do.
    #[serde(default)]
    pub to_agent: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    /// A message for the project's agent (the project needs `agent = true`).
    #[serde(default)]
    pub agent: Option<String>,
    /// Model for prompt runs, as `<endpoint>:<model>`; defaults to `models.default`.
    #[serde(default)]
    pub model: Option<String>,
    /// Longest a run may take; default one hour.
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

/// `workflow.triggers`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowTriggers {
    #[default]
    On,
    Off,
}

/// Workflow packs and context retrieval (see docs/18-workflow-contract.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkflowSettings {
    /// Off turns off workflow packs and project instruction files entirely.
    pub enabled: bool,
    /// Workflow folders, such as a clone of Imperium Doctrine.
    pub packs: Vec<PathBuf>,
    pub enforce: Enforce,
    /// With no `packs`, use the bundled Imperium Doctrine snapshot.
    pub default_pack: bool,
    /// Workflow runs that execute at once; further runs queue.
    pub max_concurrent_runs: u32,
    /// Whether a run the daemon was stopped under is continued when it starts again.
    pub resume_on_start: bool,
    /// Whether a phrase in the user's own message may offer a workflow run.
    pub triggers: WorkflowTriggers,
}

impl Default for WorkflowSettings {
    fn default() -> Self {
        WorkflowSettings {
            enabled: true,
            packs: Vec::new(),
            enforce: Enforce::Warn,
            default_pack: true,
            max_concurrent_runs: 1,
            resume_on_start: true,
            triggers: WorkflowTriggers::On,
        }
    }
}

/// The pack-level policy choices Imperium makes for the user.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PolicySettings {
    /// The root agent's personality id; empty or `none` turns personalities off. Resolved when
    /// a session starts: an id that is not found (or cannot name a file) falls back to
    /// the default with a notice, so a typo never stops the config from loading.
    pub personality: String,
    /// Whether the workflow pack's voice-strength rules apply to the selected personality.
    pub voice_strength: VoiceStrength,
}

impl Default for PolicySettings {
    fn default() -> Self {
        PolicySettings {
            // imperium_workflow::DEFAULT_PERSONALITY, which resolves without any pack.
            personality: "marcus_aurelius".into(),
            voice_strength: VoiceStrength::On,
        }
    }
}

/// Whether the pack's voice-strength rules (`personalities/voice.md`) are added to the
/// personality's prompt text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceStrength {
    #[default]
    On,
    Off,
}

/// Whether agents must load their required context before writing or running anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Enforce {
    RequiredBeforeAction,
    Warn,
    Off,
}
