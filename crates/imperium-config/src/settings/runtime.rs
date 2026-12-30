use super::*;

/// Inference runtimes the daemon supervises.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct RuntimeSettings {
    pub llamacpp: LlamaCppSettings,
    #[serde(default)]
    pub vllm: VllmSettings,
    #[serde(default)]
    pub cursus: CursusSettings,
}

/// `[runtime.cursus]`: `cursus-server` serves Cursus weight files (Princeps). There are no release builds yet: it runs
/// only from a binary the user built and approved (`imperium runtime cursus use <path>`), which is
/// copied into the data folder and re-hashed at every launch.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CursusSettings {
    /// The `cursus-server` the user built and approved, as they named it; what runs is the approved
    /// copy in `<data>/runtimes/cursus-server/user/<sha256>/`. Unset, Cursus models cannot load. Never
    /// searched for on `PATH`.
    pub custom_path: Option<PathBuf>,
    /// `auto` (CUDA when the model fits on the GPU, else the CPU), `cuda`, or `cpu`.
    pub device: String,
    // TODO: `quant` (`--quant`) and `speculate` (`--speculate`) return when the published
    // cursus-server (Imperium-Models main) takes those flags.
    /// Most tokens one call may use: `auto` (the model's ceiling, capped to what fits) or a
    /// number. Prefill, not memory, is the cost of a long context.
    pub context: ContextLimit,
    /// Extra arguments passed to every `cursus-server`; `--host` and `--port` are refused.
    pub extra_args: Vec<String>,
    /// `ask` (say that a newer release is pinned, and wait for `runtime cursus update`) or `off`.
    /// Neither installs anything by itself.
    pub update: String,
}

/// `runtime.cursus.context` by default: 32k tokens per call.
pub const CURSUS_DEFAULT_CONTEXT: u32 = 32_768;

impl Default for CursusSettings {
    fn default() -> Self {
        CursusSettings {
            custom_path: None,
            device: "auto".into(),
            context: ContextLimit::Tokens(CURSUS_DEFAULT_CONTEXT),
            extra_args: Vec::new(),
            update: "ask".into(),
        }
    }
}

/// Whether `arg` moves where a server listens: `--host`, `--port`, their `=` forms, and any
/// abbreviation a flag parser could take for them (`--ho`, `--po`, ...).
pub fn moves_listener(arg: &str) -> bool {
    let flag = arg.split('=').next().unwrap_or(arg).to_ascii_lowercase();
    let Some(name) = flag.strip_prefix("--") else {
        return false;
    };
    name.len() >= 2 && ("host".starts_with(name) || "port".starts_with(name))
}

impl CursusSettings {
    /// Checks the choices and that `extra_args` cannot move the server off `127.0.0.1`.
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.device.as_str(), "auto" | "cuda" | "cpu") {
            return Err(format!(
                "runtime.cursus.device must be auto, cuda or cpu, not {:?}",
                self.device
            ));
        }
        if let Some(path) = &self.custom_path
            && !path.is_absolute()
        {
            return Err(format!(
                "runtime.cursus.custom_path must be an absolute path, not {:?}",
                path.display().to_string()
            ));
        }
        if let Some(arg) = self.extra_args.iter().find(|arg| moves_listener(arg)) {
            return Err(format!(
                "runtime.cursus.extra_args cannot set {arg:?}: cursus-server always listens on 127.0.0.1 \
                 at a port Imperium picks"
            ));
        }
        Ok(())
    }
}

/// vLLM serves Hugging Face model folders (Linux, WSL2 including from Windows, or a remote host).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct VllmSettings {
    /// The `vllm` executable. Empty (the default) is the managed environment when one is set up
    /// (`imperium runtime vllm setup`), else `vllm` on `PATH`; any value, `vllm` included, is
    /// used as it is.
    pub command: String,
    /// Upper bound for vLLM's `--gpu-memory-utilization`.
    pub max_gpu_memory_utilization: f64,
    pub extra_args: Vec<String>,
    /// The vLLM release `imperium runtime vllm setup` installs; empty is the pinned one
    /// (`runtimes/vllm.env`).
    pub version: String,
    /// The Docker image `imperium runtime vllm setup --docker` pulls; empty is the pinned one.
    pub docker_image: String,
    /// The WSL2 distribution vLLM runs in on Windows (`imperium runtime vllm setup --wsl`);
    /// empty is WSL's default distribution.
    pub wsl_distro: String,
}

impl Default for VllmSettings {
    fn default() -> Self {
        VllmSettings {
            command: String::new(),
            max_gpu_memory_utilization: 0.9,
            extra_args: Vec::new(),
            version: String::new(),
            docker_image: String::new(),
            wsl_distro: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct LlamaCppSettings {
    pub backend: String,
    /// A `llama-server` executable to use instead of a runtime pack.
    #[serde(default)]
    pub custom_path: Option<PathBuf>,
    /// With no runtime installed and no `custom_path`, use a `llama-server` found on this
    /// machine.
    #[serde(default = "default_true")]
    pub find_existing: bool,
    /// With no usable `llama-server` (or only a CPU build on a machine with a GPU), offer
    /// llama.cpp's build for this machine the first time a local model is needed; nothing is
    /// downloaded until the user approves it.
    #[serde(default = "default_true")]
    pub auto_install: bool,
    /// `off`, `ask`, or `auto`: updating a `llama-server` a package manager installed when it
    /// is older than the pinned llama.cpp release.
    #[serde(default = "default_update_external")]
    pub update_external: String,
    /// Look for a newer llama.cpp release at most once a day (while local models are on) and
    /// show it; a check downloads nothing.
    #[serde(default = "default_true")]
    pub check_updates: bool,
    /// Use this user's own llama.cpp builds (in the data folder) before the machine-wide
    /// install; off, a machine-wide build installed by an administrator serves every account.
    #[serde(default)]
    pub prefer_user_build: bool,
    /// Seconds a model no live session uses stays loaded while idle. One a live session has used
    /// stays at least 15 minutes, or this long when longer; 0 unloads any idle model at once.
    pub idle_unload_s: u64,
    /// Most tokens one agent may use on a local model: `auto` or a number.
    pub context: ContextLimit,
    /// Deprecated: with a fixed context, sizes the starting KV pool (`context × parallel`).
    pub parallel: u32,
    /// Default `--parallel` of each model (also written `max_slots`); unset takes the larger of
    /// 16 and `parallel`.
    #[serde(alias = "max_slots")]
    #[serde(default)]
    pub slots: Option<u32>,
    /// Default tokens of KV cache all slots of a model share.
    #[serde(default)]
    pub pool_tokens: Option<u32>,
    /// The KV pool a model no `pool_tokens` fixes starts with: `auto` (the context ceiling, so
    /// no agent's call restarts it to grow) or a number of tokens it starts at and grows from on
    /// demand.
    #[serde(default)]
    pub initial_pool: ContextLimit,
    /// Default type of the K and V cache.
    pub cache_type: String,
    /// `auto`, `on`, or `off`.
    #[serde(default = "default_flash_attn")]
    pub flash_attn: String,
    /// Most tokens one reply may generate before it is retried without a cap; 0 = no cap.
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    /// Most tokens a local model may think in one call at medium effort before the thinking is
    /// ended and the call sent once more with thinking off; low, high and max scale it (a quarter,
    /// twice, four times). 0 = no limit at any effort. It bounds one call's thinking, never how many
    /// calls an agent makes.
    #[serde(default = "default_max_thinking_tokens")]
    pub max_thinking_tokens: u32,
    /// Settings of single local models, by model id.
    #[serde(default)]
    pub models: BTreeMap<String, LocalModelSettings>,
    pub ram_headroom_mb: u64,
    /// Host memory for llama.cpp's prompt cache (`--cache-ram`), before it is capped to the RAM
    /// the model leaves free; 0 disables it.
    pub cache_ram_mb: u64,
    /// Disk for the saved slots of swapped-out models (`--slot-save-path`); 0 turns saving off.
    pub swap_cache_mb: u64,
    /// How long a model with an agent mid-turn on it is kept before another may swap it out.
    pub min_residency_s: u64,
    /// Swaps per minute before swapping pauses; 0 turns swapping off.
    pub max_swaps_per_min: u32,
    /// How many times the GPU memory a model must get alone, over beside idle models, for them
    /// to be swapped out for it.
    pub swap_gain: f64,
    /// Re-plans a running model's GPU offload when VRAM frees up: it restarts, once its calls
    /// have drained, with more of its layers on the GPU.
    #[serde(default = "default_true")]
    pub gpu_rebalance: bool,
    /// Longest a call waits for room or a slot on a local model.
    pub max_wait_s: u64,
    /// Extra arguments passed to every `llama-server`.
    #[serde(default)]
    pub extra_args: Vec<String>,
}

fn default_update_external() -> String {
    "ask".into()
}

fn default_flash_attn() -> String {
    "auto".into()
}

fn default_max_output_tokens() -> u32 {
    8192
}

fn default_max_thinking_tokens() -> u32 {
    4096
}

/// Overrides for the hardware probe, for machines it cannot read (or to plan as if memory were
/// smaller). Values are in MiB.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct HardwareSettings {
    #[serde(default)]
    pub vram_mb: Option<u64>,
    #[serde(default)]
    pub ram_mb: Option<u64>,
}

/// Where MSI Afterburner usually installs its executable.
pub const AFTERBURNER_DEFAULT_PATH: &str =
    r"C:\Program Files (x86)\MSI Afterburner\MSIAfterburner.exe";
/// Afterburner saves five profiles, selected with `-Profile1` to `-Profile5`.
pub const GPU_PROFILE_SLOTS: std::ops::RangeInclusive<u8> = 1..=5;

/// The program that switches the GPU's clock profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuBackend {
    /// MSI Afterburner: `MSIAfterburner.exe -ProfileN`.
    Afterburner,
}

/// `[gpu]`: switch the GPU to a saved compute profile while a local model, training run or media
/// job uses it, and back to the user's own profile when the last one stops. Imperium only
/// selects profiles the user saved in the backend; it never sets clocks itself. Off by default.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct GpuSettings {
    pub enabled: bool,
    pub backend: GpuBackend,
    /// The Afterburner executable.
    pub afterburner_path: PathBuf,
    /// The saved profile (1 to 5) to select while the GPU is in use: the user's stock or
    /// otherwise compute-stable one. Unset keeps switching off.
    #[serde(deserialize_with = "deserialize_profile")]
    pub compute_profile: Option<u8>,
    /// The saved profile (1 to 5) to select when the last GPU job stops: the user's own. Unset
    /// keeps switching off, so Imperium never leaves the GPU on a profile it cannot undo.
    #[serde(deserialize_with = "deserialize_profile")]
    pub restore_profile: Option<u8>,
    /// Highest graphics clock (MHz) `nvidia-smi` may report before a job's start is warned about.
    pub max_clock_mhz: Option<u32>,
}

/// Reads a saved-profile number, refusing anything outside [`GPU_PROFILE_SLOTS`] with a message
/// that names the range (a bare `u8` would fail the whole config with "expected u8" for 300).
fn deserialize_profile<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<i64>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(n) => u8::try_from(n)
            .ok()
            .filter(|p| GPU_PROFILE_SLOTS.contains(p))
            .map(Some)
            .ok_or_else(|| {
                serde::de::Error::custom(format!(
                    "gpu profile {n} is not a saved profile; use a number from 1 to 5"
                ))
            }),
    }
}

impl Default for GpuSettings {
    fn default() -> Self {
        GpuSettings {
            enabled: false,
            backend: GpuBackend::Afterburner,
            afterburner_path: PathBuf::from(AFTERBURNER_DEFAULT_PATH),
            compute_profile: None,
            restore_profile: None,
            max_clock_mhz: None,
        }
    }
}

impl GpuSettings {
    /// Whether profile switching is on and both profiles are valid saved-profile numbers.
    pub fn switching(&self) -> bool {
        let valid = |p: Option<u8>| p.is_some_and(|p| GPU_PROFILE_SLOTS.contains(&p));
        self.enabled && valid(self.compute_profile) && valid(self.restore_profile)
    }
}
