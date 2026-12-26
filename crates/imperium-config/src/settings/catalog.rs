use super::*;

/// One row of the model table, written as `[[models.catalog]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CatalogEntry {
    /// Short, unique name that delegation rules and agents use to refer to the model.
    pub id: String,
    /// `<endpoint>:<model>`.
    pub spec: String,
    /// A display name clients show instead of the id, such as `Qwen 3 (4B)`; the id stays
    /// what rules, agents and `--model` use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// The model card: what the model is good at (coding, writing, research, ...) and notes,
    /// which agents read through `list_models` when they pick a model to delegate to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    /// Whether the model runs on this machine (or one you control) or at a hosted provider.
    pub location: Location,
    pub tier: Tier,
    /// Free-form labels, such as `code` or `vision`, that rules can match.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Tokens the model reads per request, for context breakdowns. llama.cpp models report
    /// their own; for other models the window is unknown unless given here.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// Whether the model can reason, so sessions on it send their reasoning effort. Unset, a
    /// `reasoning` or `thinking` tag says yes (`no-reasoning` says no), else a local model's
    /// chat template decides, else the model's name (known reasoning models).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    /// `cpu` pins a llama.cpp model to the CPU lane: its own server with no GPU layers, its
    /// weights and KV cache in system RAM, never taking VRAM or part in GPU swaps.
    #[serde(default)]
    pub placement: ModelPlacement,
    /// Slots of a CPU-pinned model (model calls served at once). A CPU lane is slow, so it
    /// serves one call at a time unless the cores allow more; only valid with
    /// `placement = "cpu"`.
    #[serde(default)]
    pub parallel: Option<u32>,
    /// Context (tokens) per slot of a CPU-pinned row; default `runtime.llamacpp.context`. Only
    /// valid with `placement = "cpu"`.
    #[serde(default)]
    pub context: Option<u32>,
    /// Longest (seconds) a call waits for a slot on, or room to load, a CPU-pinned row; the
    /// default is an hour or `runtime.llamacpp.max_wait_s` if longer, since calls queue behind
    /// tasks that take minutes. Only valid with `placement = "cpu"`.
    #[serde(default)]
    pub max_wait_s: Option<u64>,
    /// How long (seconds) a hosted provider keeps a prompt cached for this model, which a
    /// knowledge agent's cost estimate uses (docs/21); unset, 5 minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_lifetime_s: Option<u32>,
    /// Whether the provider runs tools by itself (a hosted web search, code execution) when this
    /// model is called. Unset, the endpoint's `provider_tools` says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_tools: Option<bool>,
    /// False leaves the row out of routing.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

impl CatalogEntry {
    /// Whether the row says its model reasons: its `reasoning` setting, else its tags; `None`
    /// when it says neither (the model's template or name then decides).
    pub fn reasoning_setting(&self) -> Option<bool> {
        self.reasoning
            .or_else(|| imperium_api::reasoning_from_tags(&self.tags))
    }

    /// The name of a CPU-lane-only key this row sets, if any.
    pub(super) fn lane_key_set(&self) -> Option<&'static str> {
        if self.parallel.is_some() {
            Some("parallel")
        } else if self.context.is_some() {
            Some("context")
        } else if self.max_wait_s.is_some() {
            Some("max_wait_s")
        } else {
            None
        }
    }

    /// The id of the local llama.cpp model a `llamacpp:<id>` spec names.
    pub fn llamacpp_model(&self) -> Option<&str> {
        self.spec
            .strip_prefix(LLAMACPP_ENDPOINT)
            .and_then(|rest| rest.strip_prefix(':'))
            .filter(|id| !id.is_empty())
    }
}

/// Where a local model is placed in memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPlacement {
    /// The memory planner decides: the GPU when it fits, otherwise split with system memory.
    #[default]
    Auto,
    /// The CPU lane: entirely in system RAM, served on the CPU.
    Cpu,
}

impl ModelPlacement {
    pub fn as_str(self) -> &'static str {
        match self {
            ModelPlacement::Auto => "auto",
            ModelPlacement::Cpu => "cpu",
        }
    }
}

/// Where a model runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Location {
    Local,
    Cloud,
}

impl Location {
    pub fn as_str(self) -> &'static str {
        match self {
            Location::Local => "local",
            Location::Cloud => "cloud",
        }
    }
}

impl std::str::FromStr for Location {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "local" => Ok(Location::Local),
            "cloud" => Ok(Location::Cloud),
            other => Err(format!("unknown location {other:?}; use local or cloud")),
        }
    }
}
