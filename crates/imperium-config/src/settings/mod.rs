use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use imperium_api::{Effort, Pricing};
use serde::{Deserialize, Serialize};

use crate::SecretName;
use crate::local_models::{ContextLimit, LocalModelSettings, TableOverride};

mod catalog;
mod defaults;
mod endpoint;
mod extensions;
mod github;
mod harness;
mod isolation;
mod knowledge;
mod media;
mod memory;
mod models;
mod platform;
mod ratio;
mod remote;
mod routing;
mod runtime;
mod session;
#[cfg(test)]
mod tests;
mod web;
mod workflow;
mod worktree;

pub use self::catalog::*;
pub(crate) use self::defaults::DEFAULTS;
pub use self::endpoint::*;
pub use self::extensions::*;
pub use self::github::*;
pub use self::harness::*;
pub use self::isolation::*;
pub use self::knowledge::*;
pub use self::media::*;
pub use self::memory::*;
pub use self::models::*;
pub use self::platform::*;
pub use self::ratio::*;
pub use self::remote::*;
pub use self::routing::*;
pub use self::runtime::*;
pub use self::session::*;
pub use self::web::*;
pub use self::workflow::*;
pub use self::worktree::*;

/// Typed view of the merged configuration. Keys this build does not know are ignored, so a
/// config written for a newer version still loads.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Settings {
    pub daemon: DaemonSettings,
    pub agents: AgentSettings,
    #[serde(default)]
    pub models: ModelSettings,
    /// OpenAI-compatible endpoints by id.
    #[serde(default)]
    pub endpoints: BTreeMap<String, EndpointSettings>,
    #[serde(default)]
    pub routing: RoutingSettings,
    pub runtime: RuntimeSettings,
    #[serde(default)]
    pub hardware: HardwareSettings,
    /// `[gpu]`: compute clock profiles while a GPU job runs (see docs/plans/gpu-clock-profiles.md).
    #[serde(default)]
    pub gpu: GpuSettings,
    #[serde(default)]
    pub mcp: McpSettings,
    #[serde(default)]
    pub extensions: ExtensionSettings,
    /// `[plugins]`: plugin marketplaces (see docs/06-extensibility.md#plugin-marketplaces).
    #[serde(default)]
    pub plugins: PluginSettings,
    #[serde(default)]
    pub memory: MemorySettings,
    #[serde(default)]
    pub workflow: WorkflowSettings,
    /// `[policy]`: the root agent's personality (see docs/08-agent-policy.md#personalities).
    #[serde(default)]
    pub policy: PolicySettings,
    #[serde(default)]
    pub github: GithubSettings,
    /// `[secrets]`: which store holds secrets.
    #[serde(default)]
    pub secrets: SecretsSettings,
    #[serde(default)]
    pub isolation: IsolationSettings,
    #[serde(default)]
    pub web: WebSettings,
    #[serde(default)]
    pub pets: PetSettings,
    #[serde(default)]
    pub media: MediaSettings,
    /// `[voice]`: where push-to-talk speech is transcribed (see docs/07).
    #[serde(default)]
    pub voice: VoiceSettings,
    #[serde(default)]
    pub phone: PhoneSettings,
    /// `[remote.tls]`: the remote TLS listener (see docs/02).
    #[serde(default)]
    pub remote: RemoteSettings,
    /// `[api.openai_compatible]`: the local API server for other tools (see docs/04).
    #[serde(default)]
    pub api: ApiSettings,
    #[serde(default)]
    pub resume: ResumeSettings,
    /// How busy the machine must be before autonomous work yields (see docs/14).
    #[serde(default)]
    pub load: LoadSettings,
    /// `[initiative]`: how often and how far environments' persistent agents act on their own
    /// (see docs/14).
    #[serde(default)]
    pub initiative: InitiativeSettings,
    #[serde(default)]
    pub sessions: SessionSettings,
    /// `[worktrees]`: where git worktrees go, what they are named and made from, and when they
    /// are cleaned up (see docs/14-projects-and-automation.md#worktrees).
    #[serde(default)]
    pub worktrees: WorktreeSettings,
    /// `[workspaces]`: where each environment's working folder lives (see docs/10).
    #[serde(default)]
    pub workspaces: WorkspacesSettings,
    /// `[context]`: when agents compact their conversations (see docs/03).
    #[serde(default)]
    pub context: ContextSettings,
    /// `[harness]`: aids for small models (see docs/03-agent-engine.md#harness-aids-for-small-models).
    #[serde(default)]
    pub harness: HarnessSettings,
    /// `[ratio]`: harnesses written in Ratio. On unless the user's
    /// own config turns it off; an environment's config can only turn it off too.
    #[serde(default)]
    pub ratio: RatioSettings,
    /// `[escalation]`: the user's opt-in to a takeover of a subagent task that keeps being
    /// rejected (see docs/03-agent-engine.md#escalation-takeover). Nothing is bound by default;
    /// read only from the user's own `config.toml`.
    #[serde(default)]
    pub escalation: EscalationSettings,
    /// `[knowledge]`: knowledge agents, subagents kept so others can ask them questions (see
    /// docs/21-knowledge-agents.md).
    #[serde(default)]
    pub knowledge: KnowledgeSettings,
    /// `[attachments]`: describing images for models that cannot see them (see docs/07).
    #[serde(default)]
    pub attachments: AttachmentSettings,
    /// `[plan]`: whether an agent's plan waits for the user.
    #[serde(default)]
    pub plan: PlanSettings,
    /// `[update]`: the release channel.
    #[serde(default)]
    pub update: UpdateSettings,
    /// `[browser]`: the browser tools' cookies, diagnostics and blocked sites.
    #[serde(default)]
    pub browser: BrowserSettings,
    /// `[handover]`: taking over conversations from the user's other computers.
    #[serde(default)]
    pub handover: HandoverSettings,
    /// `[tools]`: switches for single built-in tools.
    #[serde(default)]
    pub tools: ToolsSettings,
    /// `[eval]`: evaluation before a promotion.
    #[serde(default)]
    pub eval: EvalSettings,
    /// `[permissions]`: path grants and rules for every environment (see docs/05).
    #[serde(default)]
    pub permissions: crate::PermissionSettings,
    /// `[budgets]`: token and cost budgets with alerts (see docs/10, Budgets).
    #[serde(default)]
    pub budgets: crate::BudgetSettings,
    /// `[[projects]]`: per-project settings, such as the project agent.
    #[serde(default)]
    pub projects: Vec<ProjectSettings>,
    /// `[[schedules]]`: tasks the daemon runs on a timetable (see docs/14).
    #[serde(default)]
    pub schedules: Vec<ScheduleSettings>,
    /// `[[hooks]]`: commands run at points in a session (see docs/06-extensibility.md#hooks).
    #[serde(default)]
    pub hooks: Vec<HookSettings>,
    /// `[terminal]`: the desktop app's terminal panes (see docs/10-configuration.md#implemented-settings).
    /// Read from the user's own layers only: an environment's `.imperium/config.toml` cannot
    /// set it.
    #[serde(default)]
    pub terminal: TerminalSettings,
    /// `[files]`: the desktop app's file editor. Read from the user's own layers only, like
    /// `[terminal]`.
    #[serde(default)]
    pub files: FilesSettings,
    /// `[limits]`: caps on every process Imperium starts. Only the user's own layers raise a
    /// cap; an environment's file and `IMPERIUM_LIMITS__*` variables can only lower one (see
    /// docs/05-tools-and-isolation.md#resource-caps-implemented-in-part).
    #[serde(default)]
    pub limits: crate::LimitsSettings,
    #[serde(default)]
    pub scheduler: SchedulerSettings,
    #[serde(default)]
    pub profile: ProfileSettings,
    #[serde(default)]
    pub pool: PoolSettings,
    #[serde(default)]
    pub editor: EditorSettings,
}

impl Settings {
    /// Whether the settings show local models set up on purpose: a model folder or download
    /// folder, a local model of the model table, per-model llama.cpp settings, a custom
    /// `llama-server`, or a local default model. The migration writes `models.local.enabled`
    /// as true for a user with any of these (or a non-empty download folder); until it has run
    /// (`models.local.migrated`), a config with none of the switch set is read the same way.
    pub fn has_local_setup(&self) -> bool {
        let models = &self.models;
        !models.folders.is_empty()
            || models.download_dir.is_some()
            || !self.runtime.llamacpp.models.is_empty()
            || self.runtime.llamacpp.custom_path.is_some()
            || models
                .catalog
                .iter()
                .any(|entry| entry.location == Location::Local || is_local_spec(&entry.spec))
            || models.default.as_deref().is_some_and(is_local_spec)
    }
}

/// The terminals the daemon runs for the desktop app's Terminal panel.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TerminalSettings {
    /// Off refuses every new terminal.
    pub enabled: bool,
    /// The program and its arguments; empty picks the account's shell (Unix) or PowerShell
    /// (Windows). A bare program name is looked up on `PATH`, skipping relative entries and
    /// entries inside the session's folders.
    pub shell: Vec<String>,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            shell: Vec::new(),
        }
    }
}

/// What the daemon does for the desktop app's file editor.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct FilesSettings {
    /// Off refuses every save (`files.write`), and files are read as not writable.
    pub write_enabled: bool,
}

impl Default for FilesSettings {
    fn default() -> Self {
        Self {
            write_enabled: true,
        }
    }
}

/// The endpoint id that names models served by the supervised llama.cpp runtime, as in
/// `llamacpp:<local model id>`.
pub const LLAMACPP_ENDPOINT: &str = "llamacpp";

/// The endpoint id that names Hugging Face models served by supervised vLLM, as in
/// `vllm:<folder name>`.
pub const VLLM_ENDPOINT: &str = "vllm";

/// The endpoint id that names Cursus models (Princeps) served by a supervised `cursus-server`, as in
/// `cursus:<weight file stem>`.
pub const CURSUS_ENDPOINT: &str = imperium_policy::old_runtime::NEW_NAME;

/// The endpoint ids of the runtimes the daemon supervises: a spec on one of them names a local
/// model in `models.folders`.
pub const LOCAL_ENDPOINTS: [&str; 3] = [LLAMACPP_ENDPOINT, VLLM_ENDPOINT, CURSUS_ENDPOINT];

/// Whether `endpoint` is one of [`LOCAL_ENDPOINTS`].
pub fn is_local_endpoint(endpoint: &str) -> bool {
    LOCAL_ENDPOINTS.contains(&endpoint)
}

/// Why `isolation.tier = "container"` is refused in server mode (`daemon.server`).
pub const CONTAINER_TIER_ON_SERVER: &str = "isolation.tier = \"container\" is unavailable on a \
     server (daemon.server): it needs the Docker socket, which is root on the host; use \"os\" or \
     \"policy\"";

impl Settings {
    /// Checks rules that span keys: model table ids are unique, and routing rules name models
    /// that exist in the table.
    pub fn validate(&self) -> Result<(), String> {
        self.budgets.validate()?;
        self.limits.validate()?;
        for (name, server) in &self.mcp.servers {
            server.validate_limits(name)?;
        }
        self.worktrees.validate()?;
        self.sessions.validate_worktree_dir()?;
        self.validate_endpoints_and_plugins()?;
        let seen = self.validate_catalog()?;
        self.validate_routing_and_schedules(&seen)?;
        self.validate_resume_and_web()?;
        self.validate_voice_and_isolation()?;
        self.validate_github_and_runtime()?;
        self.validate_models()
    }

    /// Endpoint, marketplace and reserved-endpoint checks.
    fn validate_endpoints_and_plugins(&self) -> Result<(), String> {
        if let Some((id, _)) = self
            .endpoints
            .iter()
            .find(|(_, endpoint)| endpoint.base_url.trim().is_empty())
        {
            return Err(format!("endpoints.{id}: base_url is required"));
        }
        let mut lowered = std::collections::BTreeSet::new();
        for name in self.plugins.marketplaces.keys() {
            if !crate::valid_marketplace_name(name) {
                return Err(format!(
                    "plugins.marketplaces.{name}: a marketplace name is 1-64 letters, digits, \
                     '.', '_' or '-', not starting or ending with a dot"
                ));
            }
            if name != OFFICIAL_MARKETPLACE && name.eq_ignore_ascii_case(OFFICIAL_MARKETPLACE) {
                return Err(format!(
                    "plugins.marketplaces.{name}: the name is reserved for the official \
                     marketplace, in any letter case"
                ));
            }
            if !lowered.insert(name.to_ascii_lowercase()) {
                return Err(format!(
                    "plugins.marketplaces.{name}: another marketplace has this name apart from \
                     letter case"
                ));
            }
        }
        if let Some(official) = self.plugins.marketplaces.get(OFFICIAL_MARKETPLACE)
            && !same_marketplace_source(&official.source, OFFICIAL_MARKETPLACE_SOURCE)
        {
            return Err(format!(
                "plugins.marketplaces.{OFFICIAL_MARKETPLACE}: the name is reserved for \
                 {OFFICIAL_MARKETPLACE_SOURCE}; it can be turned off with enabled = false, not \
                 pointed at another source"
            ));
        }
        // The id Cursus had before stays reserved: specs on it are read as `cursus:`.
        for reserved in LOCAL_ENDPOINTS
            .into_iter()
            .chain([imperium_policy::old_runtime::NAME])
        {
            if self.endpoints.contains_key(reserved) {
                return Err(format!(
                    "endpoints.{reserved} is reserved for local models in models.folders"
                ));
            }
        }
        Ok(())
    }

    /// Model catalog checks; returns the catalog ids for the routing checks.
    fn validate_catalog(&self) -> Result<std::collections::BTreeSet<&str>, String> {
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.models.catalog {
            if !seen.insert(entry.id.as_str()) {
                return Err(format!("models.catalog: id {:?} is used twice", entry.id));
            }
            let served_locally = entry
                .spec
                .split_once(':')
                .is_some_and(|(endpoint, _)| is_local_endpoint(endpoint));
            if served_locally && entry.location != Location::Local {
                return Err(format!(
                    "models.catalog: {:?} runs on this machine, so its location must be local",
                    entry.id
                ));
            }
            if entry.placement == ModelPlacement::Cpu {
                if entry.location != Location::Local {
                    return Err(format!(
                        "models.catalog: {:?} has placement = \"cpu\", which needs location = \"local\"",
                        entry.id
                    ));
                }
                if entry.llamacpp_model().is_none() {
                    return Err(format!(
                        "models.catalog: {:?} has placement = \"cpu\", which needs a llama.cpp model (spec = \"{LLAMACPP_ENDPOINT}:<id>\"), not {:?}",
                        entry.id, entry.spec
                    ));
                }
            } else if let Some(key) = entry.lane_key_set() {
                return Err(format!(
                    "models.catalog: {:?} sets {key}, which only applies to placement = \"cpu\"",
                    entry.id
                ));
            }
            for (key, value) in [
                ("parallel", entry.parallel.map(u64::from)),
                ("context", entry.context.map(u64::from)),
                ("max_wait_s", entry.max_wait_s),
            ] {
                if value == Some(0) {
                    return Err(format!(
                        "models.catalog: {:?} needs {key} of at least 1",
                        entry.id
                    ));
                }
            }
        }
        for pinned in self
            .models
            .catalog
            .iter()
            .filter(|entry| entry.placement == ModelPlacement::Cpu)
        {
            if let Some(other) =
                self.models.catalog.iter().find(|entry| {
                    entry.spec == pinned.spec && entry.placement != ModelPlacement::Cpu
                })
            {
                return Err(format!(
                    "models.catalog: {:?} and {:?} name the same model {:?}, so both must use placement = \"cpu\" or neither",
                    pinned.id, other.id, pinned.spec
                ));
            }
            // The model is served once, so rows naming it cannot ask for different shapes.
            if let Some(other) = self.models.catalog.iter().find(|entry| {
                entry.spec == pinned.spec
                    && (entry.parallel, entry.context, entry.max_wait_s)
                        != (pinned.parallel, pinned.context, pinned.max_wait_s)
            }) {
                return Err(format!(
                    "models.catalog: {:?} and {:?} name the same model {:?} with different parallel, context, or max_wait_s; a model is served once, so set them the same",
                    pinned.id, other.id, pinned.spec
                ));
            }
        }
        for (key, value) in [
            ("routing.score_mtok", self.routing.score_mtok),
            ("routing.wait_usd_per_min", self.routing.wait_usd_per_min),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!(
                    "{key} must be zero or more (a finite number), not {value}"
                ));
            }
        }
        Ok(seen)
    }

    /// Routing rule, schedule and project checks.
    fn validate_routing_and_schedules(
        &self,
        seen: &std::collections::BTreeSet<&str>,
    ) -> Result<(), String> {
        for (index, rule) in self.routing.rules.iter().enumerate() {
            if let Some(unknown) = rule
                .use_models
                .iter()
                .find(|id| !seen.contains(id.as_str()))
            {
                return Err(format!(
                    "routing.rules[{index}]: {unknown:?} is not an id in models.catalog"
                ));
            }
            if let Some(unknown) = rule.escalate.iter().find(|id| !seen.contains(id.as_str())) {
                return Err(format!(
                    "routing.rules[{index}].escalate: {unknown:?} is not an id in models.catalog"
                ));
            }
        }
        let mut schedule_ids = std::collections::BTreeSet::new();
        for schedule in &self.schedules {
            if !schedule_ids.insert(schedule.id.as_str()) {
                return Err(format!("schedules: id {:?} is used twice", schedule.id));
            }
            let triggers = [
                &schedule.trigger.cron,
                &schedule.trigger.every,
                &schedule.trigger.at,
            ];
            if triggers.iter().filter(|t| t.is_some()).count() != 1 {
                return Err(format!(
                    "schedules.{}: set exactly one of trigger.cron, trigger.every, or trigger.at",
                    schedule.id
                ));
            }
            let action = &schedule.action;
            if action.project.as_os_str().is_empty() == action.environment.is_none() {
                return Err(format!(
                    "schedules.{}: set exactly one of action.project or action.environment",
                    schedule.id
                ));
            }
            if action.to_agent.is_some() && (action.agent.is_none() || action.environment.is_none())
            {
                return Err(format!(
                    "schedules.{}: action.to_agent needs action.agent and action.environment",
                    schedule.id
                ));
            }
            let kinds = [&action.prompt, &action.command, &action.agent];
            let given = kinds.iter().filter(|kind| kind.is_some()).count()
                + usize::from(action.workflow.is_some());
            if action.workflow.is_some() && action.environment.is_none() {
                return Err(format!(
                    "schedules.{}: action.workflow needs action.environment",
                    schedule.id
                ));
            }
            if given != 1 {
                return Err(format!(
                    "schedules.{}: set exactly one of action.prompt, action.command, action.agent, or action.workflow",
                    schedule.id
                ));
            }
        }
        for (index, project) in self.projects.iter().enumerate() {
            if project.path.as_os_str().is_empty() == project.environment.is_none() {
                return Err(format!(
                    "projects[{index}]: set exactly one of path or environment"
                ));
            }
        }
        Ok(())
    }

    /// Resume and web checks.
    fn validate_resume_and_web(&self) -> Result<(), String> {
        if !(1..=32).contains(&self.scheduler.max_running) {
            return Err("scheduler.max_running must be between 1 and 32".into());
        }
        if self
            .media
            .image
            .as_ref()
            .is_some_and(|image| image.backend == "sidecar")
        {
            return Err(
                "media.image.backend = \"sidecar\" is not supported: use openai or comfyui".into(),
            );
        }
        if !matches!(
            self.resume.mode.as_str(),
            "wait_for_reset" | "at_time" | "retry_every" | "stop"
        ) {
            return Err("resume.mode must be wait_for_reset, at_time, retry_every, or stop".into());
        }
        if self.resume.mode == "at_time" && self.resume.at_time.is_none() {
            return Err("resume.at_time (HH:MM) is needed when resume.mode = \"at_time\"".into());
        }
        if !matches!(
            self.web.search.as_str(),
            "none" | "local" | "searxng" | "brave" | "tavily" | "kagi" | "exa"
        ) {
            return Err(
                "web.search must be none, local, searxng, brave, tavily, kagi, or exa".into(),
            );
        }
        if let Some(name) = self.web.search_fallback.iter().find(|name| {
            !matches!(
                name.as_str(),
                "local" | "searxng" | "brave" | "tavily" | "kagi" | "exa"
            )
        }) {
            return Err(format!(
                "web.search_fallback has {name:?}; each entry must be local, searxng, brave, tavily, kagi, or exa"
            ));
        }
        self.web.local.validate()?;
        if self.web.cache_ttl_s > 30 * 24 * 3600 {
            return Err("web.cache_ttl_s must be at most 2592000 (30 days)".into());
        }
        if self.web.download_max_mb > 4096 {
            return Err("web.download_max_mb must be at most 4096 (4 GB)".into());
        }
        if let Some(dir) = &self.web.download_dir
            && !dir.as_os_str().is_empty()
            && !dir.is_absolute()
        {
            return Err("web.download_dir must be an absolute folder (or empty)".into());
        }
        Ok(())
    }

    /// Voice, web and isolation checks.
    fn validate_voice_and_isolation(&self) -> Result<(), String> {
        if !matches!(self.voice.local.gpu.as_str(), "auto" | "off") {
            return Err("voice.local.gpu must be auto or off".into());
        }
        if self.voice.local.language.trim().is_empty() {
            return Err("voice.local.language must be a language code or auto".into());
        }
        for arg in &self.voice.local.extra_args {
            let name = arg.split('=').next().unwrap_or_default();
            if matches!(
                name,
                "--inference-path" | "--host" | "--port" | "-m" | "--model"
            ) {
                return Err(format!(
                    "voice.local.extra_args may not set {name}: the daemon chooses the model, \
                     address and route itself (use voice.local.model)"
                ));
            }
        }
        if self.voice.local.start_timeout_s == 0 {
            return Err("voice.local.start_timeout_s must be at least 1".into());
        }
        if !(0.5..=2.0).contains(&self.voice.speak.rate) {
            return Err("voice.speak.rate must be between 0.5 and 2.0".into());
        }
        if !matches!(self.web.robots.as_str(), "respect" | "off") {
            return Err("web.robots must be respect or off".into());
        }
        if !matches!(self.web.robots_unreachable.as_str(), "allow" | "deny") {
            return Err("web.robots_unreachable must be allow or deny".into());
        }
        if !matches!(self.isolation.tier.as_str(), "policy" | "os" | "container") {
            return Err("isolation.tier must be policy, os, or container".into());
        }
        if !matches!(self.isolation.os_backend.as_str(), "bwrap" | "landlock") {
            return Err("isolation.os_backend must be bwrap or landlock".into());
        }
        if self.daemon.server && self.isolation.tier == "container" {
            return Err(CONTAINER_TIER_ON_SERVER.into());
        }
        Ok(())
    }

    /// GitHub, download directory, runtime and MCP server checks.
    fn validate_github_and_runtime(&self) -> Result<(), String> {
        if !matches!(self.github.autofix.push.as_str(), "ask" | "auto") {
            return Err("github.autofix.push must be ask or auto".into());
        }
        if !matches!(
            self.github.automerge.default_method.as_str(),
            "squash" | "merge" | "rebase"
        ) {
            return Err("github.automerge.default_method must be squash, merge or rebase".into());
        }
        if let Some(dir) = &self.models.download_dir
            && !dir.is_absolute()
        {
            return Err(format!(
                "models.download_dir must be an absolute path, not {:?}",
                dir.display().to_string()
            ));
        }
        self.runtime.cursus.validate()?;
        self.escalation.validate()?;
        let swap_gain = self.runtime.llamacpp.swap_gain;
        if !swap_gain.is_finite() || swap_gain < 1.0 {
            return Err(format!(
                "runtime.llamacpp.swap_gain must be a number of at least 1.0, not {swap_gain}"
            ));
        }
        for (name, server) in &self.mcp.servers {
            if server.command.is_some() == server.url.is_some() {
                return Err(format!(
                    "mcp.servers.{name}: set exactly one of command or url"
                ));
            }
        }
        Ok(())
    }
}

impl Settings {
    /// Drops every entry whose secret reference names a secret its holder may not use
    /// ([`crate::foreign_reference`]: an MCP server another owner's secret, a setting or an
    /// endpoint a server's or plugin's, anything one of Imperium's own), so the URL or command
    /// beside it never carries that secret away: the web key or the endpoint is left out, and the
    /// MCP server stays, turned off and without its secret references, so a project's or an
    /// environment's server of the same name cannot take its place (and its `mcp.<name>.oauth.…`
    /// tokens). The rest loads. Returns one warning per entry, for [`crate::Config::warnings`].
    pub(crate) fn drop_foreign_secret_references(&mut self) -> Vec<String> {
        use crate::{SecretUser, foreign_reference};
        let mut warnings = Vec::new();
        for (server, settings) in &mut self.mcp.servers {
            let user = SecretUser::Connector(server);
            let refused = settings
                .bearer_token
                .iter()
                .map(|reference| ("bearer_token".to_string(), reference))
                .chain(
                    settings
                        .secret_env
                        .iter()
                        .map(|(key, reference)| (format!("secret_env.{key}"), reference)),
                )
                .find_map(|(field, reference)| {
                    foreign_reference(user, &reference.secret).map(|why| (field, why))
                });
            if let Some((field, why)) = refused {
                warnings.push(format!(
                    "mcp.servers.{server} is turned off and its secrets left out: its {field}: {why}"
                ));
                settings.enabled = false;
                settings.bearer_token = None;
                settings.secret_env.clear();
            }
        }
        for (key, reference) in [
            ("web.api_key", &mut self.web.api_key),
            ("web.brave_key", &mut self.web.brave_key),
            ("web.tavily_key", &mut self.web.tavily_key),
            ("web.kagi_key", &mut self.web.kagi_key),
            ("web.exa_key", &mut self.web.exa_key),
        ] {
            if let Some(why) = reference
                .as_ref()
                .and_then(|reference| foreign_reference(SecretUser::Setting, &reference.secret))
            {
                warnings.push(format!("{key} is left out: {why}"));
                *reference = None;
            }
        }
        warnings.extend(crate::cloud_endpoint::apply(&mut self.endpoints));
        self.endpoints.retain(|id, endpoint| {
            // The `imperium` endpoint's key reference was settled by `cloud_endpoint::apply`.
            if crate::cloud_endpoint::is_imperium_kind(endpoint) {
                return true;
            }
            match endpoint
                .api_key
                .as_ref()
                .and_then(|reference| foreign_reference(SecretUser::Setting, &reference.secret))
            {
                Some(why) => {
                    warnings.push(format!("endpoints.{id} is left out: its api_key: {why}"));
                    false
                }
                None => true,
            }
        });
        warnings
    }
}
