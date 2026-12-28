//! Launch specs, the server and launcher seams, and the public status and event types.

use super::*;

/// How a model pinned to the CPU lane is served (from its model-table row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuLane {
    /// Slots (`--parallel`).
    pub slots: u32,
    /// Context per slot; `None` takes `runtime.llamacpp.context`.
    pub context: Option<u32>,
    /// Longest a call waits for a slot or for room; `None` takes the longer of
    /// [`CPU_LANE_MAX_WAIT_S`] and `runtime.llamacpp.max_wait_s`.
    pub max_wait_s: Option<u64>,
}

impl Default for CpuLane {
    fn default() -> Self {
        CpuLane {
            slots: CPU_LANE_SLOTS,
            context: None,
            max_wait_s: None,
        }
    }
}

impl CpuLane {
    pub(super) fn row(self) -> LaneRow {
        LaneRow {
            slots: Some(self.slots.max(1)),
            context: self.context,
            max_wait_s: self.max_wait_s,
        }
    }
}
/// How much of the earlier calls' tokens and time a new call's measurement keeps: the speed
/// follows the model's recent calls, and long generations weigh more than short ones.
pub(super) const THROUGHPUT_KEEP: f64 = 0.8;

/// The draft model a server is started with for speculative decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftSpec {
    pub path: PathBuf,
    /// `--spec-draft-n-max`; `None` keeps llama.cpp's default.
    pub max: Option<u32>,
    /// `--spec-draft-n-min`; `None` keeps llama.cpp's default.
    pub min: Option<u32>,
    /// `--spec-draft-ngl`; `None` lets llama.cpp place every layer.
    pub gpu_layers: Option<u32>,
}

/// What a server is started with.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    /// The runtime that serves the model.
    pub backend: Arc<dyn RuntimeBackend>,
    pub format: Format,
    pub model_id: String,
    pub model_path: PathBuf,
    pub mmproj: Option<PathBuf>,
    /// Tokens one session (one slot) may use.
    pub context: u32,
    /// Tokens of KV cache all slots share (`--ctx-size`).
    pub pool_tokens: u32,
    pub slots: u32,
    pub gpu_layers: u32,
    /// Layers whose mixture-of-experts expert tensors stay in RAM (`--n-cpu-moe`); 0 for none.
    pub cpu_moe_layers: u32,
    /// The model is served on the CPU alone: no GPU device is used at all, not even for
    /// compute buffers or offloaded operations (llama.cpp's `--device none`).
    pub cpu_only: bool,
    pub cache_type_k: String,
    pub cache_type_v: String,
    /// llama.cpp's `--flash-attn`: `auto`, `on`, or `off`.
    pub flash_attn: String,
    /// MiB of host memory for llama.cpp's prompt cache (`--cache-ram`), which keeps the prompts
    /// of slots that were reused by another agent so they need not be read again; 0 disables it.
    pub cache_ram_mb: u64,
    /// The folder slots are saved to before the model is swapped out (`--slot-save-path`);
    /// `None` when they are not saved.
    pub slot_save_path: Option<PathBuf>,
    /// vLLM's `--gpu-memory-utilization` (the share of GPU memory it may take).
    pub gpu_memory_utilization: f64,
    /// The draft model for speculative decoding (llama.cpp only).
    pub draft: Option<DraftSpec>,
    /// The planner's memory estimate for the server (weights, KV cache, overhead, draft and the
    /// prompt cache), from which its cap is sized ([`crate::caps`]); 0 when unknown.
    pub estimate_bytes: u64,
    pub extra_args: Vec<String>,
}

impl LaunchSpec {
    /// The runtime's arguments, without the port.
    pub fn args(&self) -> Vec<String> {
        self.backend.launch_args(self)
    }
}

/// Specs are equal when every field is and they name the same runtime.
impl PartialEq for LaunchSpec {
    fn eq(&self, other: &Self) -> bool {
        self.backend.id() == other.backend.id()
            && self.format == other.format
            && self.model_id == other.model_id
            && self.model_path == other.model_path
            && self.mmproj == other.mmproj
            && self.context == other.context
            && self.pool_tokens == other.pool_tokens
            && self.slots == other.slots
            && self.gpu_layers == other.gpu_layers
            && self.cpu_moe_layers == other.cpu_moe_layers
            && self.cpu_only == other.cpu_only
            && self.cache_type_k == other.cache_type_k
            && self.cache_type_v == other.cache_type_v
            && self.flash_attn == other.flash_attn
            && self.cache_ram_mb == other.cache_ram_mb
            && self.slot_save_path == other.slot_save_path
            && self.gpu_memory_utilization == other.gpu_memory_utilization
            && self.draft == other.draft
            && self.estimate_bytes == other.estimate_bytes
            && self.extra_args == other.extra_args
    }
}

/// What saving or restoring a slot moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SlotTransfer {
    pub tokens: u64,
    pub bytes: u64,
}

pub type SlotFuture<'a> = Pin<Box<dyn Future<Output = Result<SlotTransfer, String>> + Send + 'a>>;
pub type StopFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
pub type SpeculatingFuture<'a> = Pin<Box<dyn Future<Output = Option<bool>> + Send + 'a>>;
pub type KvTokensFuture<'a> = Pin<Box<dyn Future<Output = Option<u64>> + Send + 'a>>;

/// A running model server; dropping it stops the server.
pub trait Server: Send + Sync {
    /// OpenAI-compatible base URL, ending in `/v1`.
    fn base_url(&self) -> &str;

    /// The server's process id, for the resource monitor; `None` for in-process servers.
    fn pid(&self) -> Option<u32> {
        None
    }

    /// How the server ended, once it has exited on its own (crashed, killed from outside);
    /// `None` while it runs, and for servers that cannot tell.
    fn exited(&self) -> Option<String> {
        None
    }

    /// Saves `slot`'s cached prompt to `file` in the server's [`LaunchSpec::slot_save_path`].
    fn save_slot<'a>(&'a self, _slot: u32, _file: &'a str) -> SlotFuture<'a> {
        Box::pin(async { Err("this runtime cannot save slots".to_string()) })
    }

    /// Loads `file` from the server's [`LaunchSpec::slot_save_path`] into `slot`.
    fn restore_slot<'a>(&'a self, _slot: u32, _file: &'a str) -> SlotFuture<'a> {
        Box::pin(async { Err("this runtime cannot restore slots".to_string()) })
    }

    /// Frees `slot`'s KV cells (its prompt is gone from the server until restored).
    fn erase_slot(&self, _slot: u32) -> SlotFuture<'_> {
        Box::pin(async { Err("this runtime cannot erase slots".to_string()) })
    }

    /// Whether the running server does speculative decoding: `Some(false)` when it started
    /// with a draft model but could not set it up and runs without. `None` when it cannot say.
    fn speculating(&self) -> SpeculatingFuture<'_> {
        Box::pin(async { None })
    }

    /// How many tokens the server's slots hold in its KV cache now, by its own count. Read from
    /// the local loopback port only. `None` when it cannot say (no `/slots` endpoint, an older
    /// server, a runtime that sizes its own cache).
    fn kv_tokens(&self) -> KvTokensFuture<'_> {
        Box::pin(async { None })
    }

    /// Stops the server and returns once it has exited, so its memory is free before the next
    /// model loads.
    fn stop(&self) -> StopFuture<'_> {
        Box::pin(async {})
    }
}

pub type LaunchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn Server>, LaunchError>> + Send + 'a>>;

/// Why a server did not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchError {
    pub message: String,
    /// It was still loading when the launcher gave up, so trying again would wait as long.
    pub timed_out: bool,
    /// The server process exited while loading: why, as its log says it. The same cause twice
    /// running flags the model unusable.
    pub exit_cause: Option<String>,
    /// The process exited before it was ready and left no diagnostic in its log.
    pub unexplained_exit: bool,
}

impl LaunchError {
    pub fn timed_out(message: String) -> Self {
        LaunchError {
            message,
            timed_out: true,
            exit_cause: None,
            unexplained_exit: false,
        }
    }
}

impl LaunchError {
    /// The server process exited while loading, for `cause`.
    pub fn exited(message: String, cause: String) -> Self {
        LaunchError {
            message,
            timed_out: false,
            exit_cause: Some(cause),
            unexplained_exit: false,
        }
    }

    /// The process stopped before it was ready, without explaining the exit.
    pub fn unexplained_exit(message: String, status: String) -> Self {
        Self {
            message,
            timed_out: false,
            exit_cause: Some(status),
            unexplained_exit: true,
        }
    }

    /// The caps refused the start (`limits.models.mode = "enforce"` with nothing to enforce
    /// with): the same start is refused again, so it is not retried.
    pub fn refused(message: String) -> Self {
        LaunchError {
            message,
            timed_out: true,
            exit_cause: None,
            unexplained_exit: false,
        }
    }
}

/// A failure that came quickly, such as the process exiting or not starting.
impl From<String> for LaunchError {
    fn from(message: String) -> Self {
        LaunchError {
            message,
            timed_out: false,
            exit_cause: None,
            unexplained_exit: false,
        }
    }
}

impl From<&str> for LaunchError {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Starts servers; [`ProcessLauncher`] runs the spec's runtime as a process, tests use
/// in-process fakes.
///
/// [`ProcessLauncher`]: crate::process::ProcessLauncher
pub trait Launcher: Send + Sync + fmt::Debug {
    /// Starts a server and returns once it is ready to serve requests.
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a>;

    /// The folder its servers save slots to when their model is swapped out; `None` when slots
    /// are not saved, so a model swapped back in reads its agents' prompts again.
    fn slot_dir(&self) -> Option<PathBuf> {
        None
    }
}

/// Settings for the built-in runtimes other than llama.cpp ([`crate::backend::builtin`]).
#[derive(Debug, Clone, Default)]
pub struct Runtimes {
    pub vllm: VllmSettings,
    /// vLLM is supported on Linux (including WSL2); elsewhere Hugging Face models are listed
    /// but cannot be loaded.
    pub vllm_available: bool,
    /// `runtime.cursus.*`, for Cursus weight files.
    pub cursus: CursusSettings,
    /// Whether the approved `cursus-server` has CUDA; without it `device = "auto"` runs Cursus models
    /// on the CPU.
    pub cursus_cuda: bool,
}

/// A loaded model as the status view shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedStatus {
    pub model_id: String,
    /// The runtime serving it (`llamacpp`, `vllm`, ...).
    pub runtime: String,
    pub base_url: String,
    /// The server's process id, when it runs as a process.
    pub pid: Option<u32>,
    pub slots: u32,
    pub slots_in_use: u32,
    /// Calls waiting for a slot.
    pub queued: u32,
    pub gpu_layers: u32,
    pub all_layers_on_gpu: bool,
    /// Layers whose expert tensors stay in RAM (`--n-cpu-moe`); 0 for none.
    pub cpu_moe_layers: u32,
    pub vram_bytes: u64,
    pub ram_bytes: u64,
    /// How long it has been unused (no slot in use, no call queued, no agent mid-turn on it);
    /// `None` while it is in use.
    pub idle_for: Option<Duration>,
    /// When it will be unloaded if it stays idle; `None` while it is in use.
    pub unload_in: Option<Duration>,
    /// An agent is mid-turn on it (between its calls): it is not unloaded until the turn ends.
    pub claimed: bool,
    /// Pinned to the CPU lane.
    pub cpu_pinned: bool,
    /// Tokens one session may use.
    pub context: u32,
    /// Tokens of KV cache shared by the slots.
    pub pool_tokens: u32,
    /// Of those, tokens reserved by calls running now.
    pub pool_reserved_tokens: u32,
    /// The pool is not fixed by a setting and the runtime shares it between slots, so it can
    /// grow and shrink ([`crate::elastic`]).
    pub pool_elastic: bool,
    /// Started with a pool cut to fit beside the models loaded then.
    pub squeezed: bool,
    /// Started with settings that have changed since; it restarts once nothing is using it.
    pub stale: bool,
    /// The draft model it was started with for speculative decoding, if any.
    pub draft: Option<String>,
    /// Why a configured draft model is not in use, if so (it runs without it).
    pub draft_notice: Option<String>,
    /// Its server stopped serving and will be unloaded ([`Reason::Crashed`]).
    pub crashed: bool,
}

/// Why [`Supervisor::unload`] did not unload a model.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UnloadError {
    #[error("{0} is not loaded")]
    NotLoaded(String),
    #[error("{0} is in use by {1} slot(s); it unloads once they are released")]
    InUse(String, u32),
    #[error("{0} has calls queued for a slot; it unloads once they are served")]
    Queued(String),
    #[error("an agent is mid-turn on {0}; it unloads once the turn ends")]
    Claimed(String),
    #[error("{0} was used again since it went idle")]
    Used(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapDirection {
    Out,
    In,
}

/// A model swapped out or in, for telemetry ([`Supervisor::swap_events`]).
#[derive(Debug, Clone, PartialEq)]
pub struct SwapEvent {
    pub direction: SwapDirection,
    pub model_id: String,
    /// Out: saving its slots and stopping it. In: starting it.
    pub seconds: f64,
    /// Out: slot state written to disk. In: memory it took.
    pub bytes: u64,
    /// Out: slots saved. In: saved slots its agents will get back.
    pub slots: u32,
    /// Out: `room`, `idle`, `config` (its settings changed), `grow` (a call needs a larger KV
    /// pool), `shrink` (its pool stayed nearly empty), `promote`, `request` (`models.unload`),
    /// or `crashed` (its server exited).
    /// In: `swap` (it replaced a
    /// model) or `restore` (it came back to saved slots).
    pub reason: &'static str,
}
