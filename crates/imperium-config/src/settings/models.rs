use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct AgentSettings {
    /// Model calls one turn may make; 0 is no cap.
    pub max_steps: u32,
    pub loop_detection: bool,
    pub loop_repeat_limit: u32,
    pub loop_window: u32,
    pub resume_days: u64,
    /// Agents running at once; further spawns wait. 0 is no cap.
    #[serde(default)]
    pub max_concurrent: u32,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct ModelSettings {
    /// Model for new sessions, as `<endpoint>:<model>`, for example `openrouter:qwen/qwen3-coder`.
    #[serde(default)]
    pub default: Option<String>,
    /// Models subagents may be routed to.
    #[serde(default)]
    pub catalog: Vec<CatalogEntry>,
    /// Folders scanned recursively for GGUF models.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// Where models downloaded from Hugging Face go; see [`ModelSettings::download_dir`].
    #[serde(default)]
    pub download_dir: Option<PathBuf>,
    /// `[models.overrides."<id>"]`: what the app changes on model-table rows.
    #[serde(default)]
    pub overrides: BTreeMap<String, TableOverride>,
    /// Sessions may offer to download a suitable local model from Hugging Face when the best
    /// model available is poor for the task (see docs/04-models-and-routing.md). Nothing is
    /// downloaded without the user's consent.
    #[serde(default = "enabled")]
    pub suggest_downloads: bool,
    /// `[[models.suggestions]]`: the repositories suggestions choose from. Setting it replaces
    /// the built-in list ([`default_suggestions`]).
    #[serde(default = "default_suggestions")]
    pub suggestions: Vec<SuggestionCandidate>,
    /// Reasoning effort new sessions start with (`low`, `medium`, `high`, `max`); a session
    /// changes its own, and models that cannot reason are sent none.
    #[serde(default)]
    pub effort: Effort,
    /// Specs of models the user hid (`<endpoint>:<model>`, `llamacpp:<id>` for a local model):
    /// the desktop app keeps it in step with its hidden marks. `list_models` leaves them out, and
    /// a hidden local model outside the model table is not offered for delegation by name.
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Specs of models the user switched off in the model configuration dialog ("Use this
    /// model"): `llamacpp:<id>` or `vllm:<id>` for a local model, the row's spec for a hosted
    /// one. A disabled model is never routed or escalated to, never offered to agents by
    /// `list_models`, the API or a model picker, and cannot be the default model or picked for
    /// a session. Unlike [`ModelSettings::hidden`], which only tidies lists, it stops the model
    /// being used. A row's own `enabled = false` (see [`ModelSettings::is_disabled`]) counts too.
    #[serde(default)]
    pub disabled: Vec<String>,
    /// Which agents get the `list_models` tool: `root` (the default), `all` (subagents too), or
    /// `off`.
    #[serde(default)]
    pub list_models: ListModelsScope,
    /// `[models.local]`: the global switch for local models.
    #[serde(default)]
    pub local: LocalModelsSettings,
}

/// `[models.local]`: whether local models (llama.cpp, vLLM) may be used at all. They are off
/// until the user turns them on; the one-time migration at the first start of the version
/// that introduced the switch keeps them on for a user who had set them up before (see
/// [`Settings::has_local_setup`]). A local model runs only when this and its
/// own switch (`models.disabled`, or a row's `enabled`) are both on.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalModelsSettings {
    /// Whether local models may be routed to, selected or started. Models and runtimes stay
    /// listed (as "off") and can be configured while this is false. Nothing local downloads,
    /// installs or starts while it is false.
    pub enabled: bool,
    /// Set by the daemon's one-time migration ([`crate::migrate_local_switch`]), which writes
    /// `enabled` explicitly (on for a setup that had local models, else off). Once set, an
    /// unset `enabled` means off and is never inferred from other settings. Not a setting a
    /// client can change.
    pub migrated: bool,
    /// Whether a model loads with the settings `imperium models tune` found for it.
    pub tuned_profiles: bool,
}

impl Default for LocalModelsSettings {
    fn default() -> Self {
        LocalModelsSettings {
            enabled: false,
            migrated: false,
            tuned_profiles: true,
        }
    }
}

/// Whether `spec` names a local model: one on a [`LOCAL_ENDPOINTS`] id, or a recorded spec
/// under the id Cursus had before.
pub fn is_local_spec(spec: &str) -> bool {
    spec.split_once(':').is_some_and(|(endpoint, _)| {
        is_local_endpoint(endpoint) || endpoint == imperium_policy::old_runtime::NAME
    })
}

impl ModelSettings {
    /// Whether the global local-models switch holds `spec` (or a row of that spec located
    /// locally) back: it names a local model and `models.local.enabled` is off.
    pub fn local_off_for(&self, spec: &str) -> bool {
        !self.local.enabled
            && (is_local_spec(spec)
                || self
                    .catalog
                    .iter()
                    .any(|entry| entry.spec == spec && entry.location == Location::Local))
    }

    /// Whether the model's own switch is off: it is in `disabled`, or the model table names it
    /// and every row that does has `enabled = false`. Ignores the global local switch.
    pub fn is_switched_off(&self, spec: &str) -> bool {
        if self.disabled.iter().any(|disabled| disabled == spec) {
            return true;
        }
        let mut rows = self
            .catalog
            .iter()
            .filter(|entry| entry.spec == spec)
            .peekable();
        rows.peek().is_some() && rows.all(|entry| !entry.enabled)
    }

    /// Whether the model `spec` may not be used: its own switch is off, or it is a local model
    /// and local models are off (`models.local.enabled`).
    pub fn is_disabled(&self, spec: &str) -> bool {
        self.local_off_for(spec) || self.is_switched_off(spec)
    }

    /// The spec a model table id or a spec names: the row's spec when `name` is a row id, else
    /// `name` itself (`models.default` and `--model` take either).
    pub fn spec_of<'a>(&'a self, name: &'a str) -> &'a str {
        self.catalog
            .iter()
            .find(|entry| entry.id == name)
            .map_or(name, |entry| entry.spec.as_str())
    }

    /// The `<endpoint>:<model>` spec to store when `models.default` is set to `name`.
    ///
    /// A spec is kept as written. A model table id becomes that row's spec. A bare local model
    /// id becomes `<runtime>:<id>` when exactly one of `local` (`(runtime, id)` pairs) has it.
    /// `local` is `None` where the local models are unknown (the offline CLI), so a bare id that
    /// is not a table id is refused. The error names the form that works.
    pub fn qualify_default(
        &self,
        name: &str,
        local: Option<&[(&str, &str)]>,
    ) -> Result<String, String> {
        let name = name.trim();
        if let Some((endpoint, model)) = name.split_once(':') {
            return if endpoint.is_empty() || model.is_empty() {
                Err(bad_default(name))
            } else {
                Ok(name.to_string())
            };
        }
        if let Some(row) = self.catalog.iter().find(|row| row.id == name) {
            return Ok(row.spec.clone());
        }
        let Some(local) = local else {
            return Err(bad_default(name));
        };
        let mut found = local.iter().filter(|(_, id)| *id == name);
        match (found.next(), found.next()) {
            (Some((runtime, id)), None) => Ok(format!("{runtime}:{id}")),
            (Some(_), Some(_)) => Err(format!(
                "models.default {name:?} names local models on more than one runtime; write it as <runtime>:{name}, for example llamacpp:{name} or vllm:{name}"
            )),
            (None, _) => Err(format!(
                "{} (no local model called {name:?} was found in the model folders)",
                bad_default(name)
            )),
        }
    }

    /// Whether `models.default` names a model that is switched off (by spec or table id).
    pub fn default_is_disabled(&self) -> bool {
        self.default
            .as_deref()
            .is_some_and(|name| self.is_disabled(self.spec_of(name)))
    }

    /// Whether routing may use `entry`: the row is enabled, its model is not disabled, and it is
    /// not a local model while local models are off.
    pub fn row_enabled(&self, entry: &CatalogEntry) -> bool {
        entry.enabled
            && !self.disabled.iter().any(|disabled| disabled == &entry.spec)
            && !(!self.local.enabled
                && (entry.location == Location::Local || is_local_spec(&entry.spec)))
    }
}

/// Which agents of a session get the `list_models` tool.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListModelsScope {
    /// The root agent only: it is the one that delegates.
    #[default]
    Root,
    /// Every agent, subagents included.
    All,
    /// No agent.
    Off,
}

impl Default for ModelSettings {
    fn default() -> Self {
        ModelSettings {
            effort: Effort::default(),
            default: None,
            catalog: Vec::new(),
            folders: Vec::new(),
            download_dir: None,
            overrides: BTreeMap::new(),
            suggest_downloads: true,
            suggestions: default_suggestions(),
            hidden: Vec::new(),
            disabled: Vec::new(),
            list_models: ListModelsScope::Root,
            local: LocalModelsSettings::default(),
        }
    }
}

/// A Hugging Face GGUF repository that model suggestions may offer, written as
/// `[[models.suggestions]]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SuggestionCandidate {
    /// `owner/name` of a GGUF repository.
    pub repo: String,
    /// What it is good for: `chat`, `code`, `tools` (reliable tool calling), `vision` (needs
    /// `mmproj`).
    pub capabilities: Vec<String>,
    /// `small`, `medium`, or `large`: among choices that fit equally well, larger is preferred.
    #[serde(default = "default_size_class")]
    pub size: String,
    /// The context length the model supports, in tokens.
    pub context: u32,
    /// Download the multimodal projector too (vision models).
    #[serde(default)]
    pub mmproj: bool,
}

fn default_size_class() -> String {
    "small".into()
}

/// The built-in suggestion list: well-known GGUF repositories for general chat (small and
/// medium), code, and vision.
pub fn default_suggestions() -> Vec<SuggestionCandidate> {
    let row = |repo: &str, capabilities: &[&str], size: &str, context: u32, mmproj: bool| {
        SuggestionCandidate {
            repo: repo.into(),
            capabilities: capabilities.iter().map(|c| c.to_string()).collect(),
            size: size.into(),
            context,
            mmproj,
        }
    };
    vec![
        row(
            "Qwen/Qwen3-4B-GGUF",
            &["chat", "tools"],
            "small",
            32_768,
            false,
        ),
        row(
            "Qwen/Qwen3-14B-GGUF",
            &["chat", "tools"],
            "medium",
            32_768,
            false,
        ),
        row(
            "Qwen/Qwen2.5-Coder-7B-Instruct-GGUF",
            &["code", "chat", "tools"],
            "small",
            32_768,
            false,
        ),
        row(
            "unsloth/Qwen3-Coder-30B-A3B-Instruct-GGUF",
            &["code", "chat", "tools"],
            "medium",
            262_144,
            false,
        ),
        row(
            "unsloth/gemma-3-4b-it-GGUF",
            &["vision", "chat"],
            "small",
            131_072,
            true,
        ),
        row(
            "unsloth/gemma-3-12b-it-GGUF",
            &["vision", "chat"],
            "medium",
            131_072,
            true,
        ),
    ]
}

impl ModelSettings {
    /// Where downloads go: `download_dir`, else the first of `folders`, else
    /// `<data_dir>/models`. Each repository lands in `<owner>/<repo>/` below it.
    pub fn download_dir(&self, data_dir: &Path) -> PathBuf {
        self.download_dir
            .clone()
            .or_else(|| self.folders.first().cloned())
            .unwrap_or_else(|| data_dir.join("models"))
    }
}

/// Why a `models.default` that is not `<endpoint>:<model>` is refused.
fn bad_default(name: &str) -> String {
    format!(
        "models.default {name:?} must be written as <endpoint>:<model>; for a local model that is llamacpp:{} (`imperium models` lists the local ids)",
        name.trim_matches(':')
    )
}
