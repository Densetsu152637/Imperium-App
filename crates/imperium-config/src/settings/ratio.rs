use super::*;

/// `[ratio]`: Ratio harnesses. Every key is the user's to set:
/// an environment's `.imperium/config.toml` can only narrow it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioSettings {
    /// Whether a non-native harness may run at all, headless runs included. On by default;
    /// set `enabled = false` to refuse every non-native harness.
    pub enabled: bool,
    /// What happens at a package's trust sites (Ratio chapter 03): `allow`, `ask` or `deny`.
    pub trust: RatioTrust,
    /// Project folders whose `.imperium/harnesses/` load as `project:<name>`. Only the user's
    /// own configuration sets it: an environment's file cannot.
    pub trusted_projects: Vec<PathBuf>,
    /// Secrecy labels (Ratio chapter 03), opt-in.
    pub secrets: RatioSecrets,
    /// Path globs whose contents are secret.
    pub secret_paths: Vec<String>,
    /// Command prefixes whose output is secret.
    pub secret_commands: Vec<String>,
    /// `debug`, `info`, `warn` or `error`.
    pub log_level: String,
    /// The interpreter's limits for one turn of a harness.
    pub limits: RatioLimits,
    /// Packages a model writes during a session (Ratio chapter 07).
    pub authored: RatioAuthored,
    /// Most live harness positions streamed to a client per second (at most 60).
    pub live_view_rate: u32,
}

impl Default for RatioSettings {
    fn default() -> Self {
        RatioSettings {
            enabled: true,
            trust: RatioTrust::Ask,
            trusted_projects: Vec::new(),
            secrets: RatioSecrets::default(),
            secret_paths: Vec::new(),
            secret_commands: Vec::new(),
            log_level: "info".into(),
            limits: RatioLimits::default(),
            authored: RatioAuthored::default(),
            live_view_rate: 10,
        }
    }
}

/// `ratio.trust`: what a trust site does, from the loosest to the strictest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RatioTrust {
    Allow,
    #[default]
    Ask,
    Deny,
}

impl RatioTrust {
    pub fn as_str(self) -> &'static str {
        match self {
            RatioTrust::Allow => "allow",
            RatioTrust::Ask => "ask",
            RatioTrust::Deny => "deny",
        }
    }

    pub fn parse(text: &str) -> Option<RatioTrust> {
        match text {
            "allow" => Some(RatioTrust::Allow),
            "ask" => Some(RatioTrust::Ask),
            "deny" => Some(RatioTrust::Deny),
            _ => None,
        }
    }
}

/// `ratio.secrets`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioSecrets {
    pub enabled: bool,
}

/// `ratio.limits`: an interpreter's limits for one turn (Ratio chapter 08). An environment can
/// only lower each one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioLimits {
    pub steps: u64,
    pub heap_mb: u64,
    pub call_depth: u64,
    pub depth: u64,
    pub width: u64,
    pub tool_calls: u64,
    pub min_reply_tokens: u64,
}

impl Default for RatioLimits {
    fn default() -> Self {
        RatioLimits {
            steps: 5_000_000,
            heap_mb: 64,
            call_depth: 512,
            depth: 8,
            width: 16,
            tool_calls: 500,
            min_reply_tokens: 256,
        }
    }
}

impl RatioLimits {
    /// Every limit by its key, for narrowing leaf by leaf.
    pub fn entries_mut(&mut self) -> [(&'static str, &mut u64); 7] {
        [
            ("steps", &mut self.steps),
            ("heap_mb", &mut self.heap_mb),
            ("call_depth", &mut self.call_depth),
            ("depth", &mut self.depth),
            ("width", &mut self.width),
            ("tool_calls", &mut self.tool_calls),
            ("min_reply_tokens", &mut self.min_reply_tokens),
        ]
    }
}

/// `ratio.authored`: whether a session's root agent may write harnesses and run them contained.
/// Off by default, and only the user's own configuration turns it on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioAuthored {
    pub enabled: bool,
    pub contained_budget: RatioContainedBudget,
}

impl Default for RatioAuthored {
    fn default() -> Self {
        RatioAuthored {
            enabled: false,
            contained_budget: RatioContainedBudget::default(),
        }
    }
}

/// `ratio.authored.contained_budget`: the most one contained run may spend.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RatioContainedBudget {
    pub tokens: u64,
    pub model_calls: u64,
    pub wall_s: u64,
}

impl Default for RatioContainedBudget {
    fn default() -> Self {
        RatioContainedBudget {
            tokens: 50_000,
            model_calls: 20,
            wall_s: 120,
        }
    }
}
