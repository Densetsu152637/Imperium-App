use super::*;

/// Notification sent to every client as a download progresses and when it ends. The payload is
/// a [`DownloadJob`].
pub const MODEL_DOWNLOAD_PROGRESS: &str = "models.download_progress";

/// Notification sent to every client when a local model is unloaded to make room for another
/// (or after `idle_unload_s`), with its slots saved to disk. The payload is a [`ModelSwap`].
pub const MODEL_SWAPPED_OUT: &str = "model.swapped_out";

/// Notification sent to every client when a local model is loaded in place of one swapped out,
/// or comes back with saved slots. The payload is a [`ModelSwap`].
pub const MODEL_SWAPPED_IN: &str = "model.swapped_in";

/// Notification sent to every client for each move of local-model memory the daemon's residency
/// controller makes or the runtime makes for a call: a model loaded or unloaded, an agent's
/// slot saved or restored, a KV pool resized, or the memory budget changed. The payload is a
/// [`ModelResidency`].
pub const MODEL_RESIDENCY: &str = "model.residency";

wire_float!(
    /// One move of local-model memory and why it happened.
    pub struct ModelResidency {
        /// `load`, `unload`, `pause`, `save_slot`, `restore_slot`, `resize_pool`, or `set_budget`.
        pub action: String,
        /// The model moved; absent for `set_budget`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub model_id: Option<String>,
        /// The agent (`<session>/<agent>`) whose slot was saved or restored.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub holder: Option<String>,
        /// Why: `call` (a model call needed it), `resume` (an agent going on after waiting got its
        /// context back), `room` (another model did not fit beside it), `more_gpu` (another model
        /// gets more layers on the GPU without it), `swap_gain` (another model gets `swap_gain`
        /// times the GPU memory without it), `gpu_rule` (nothing generated, so models not
        /// generating gave way rather than let a call run on the CPU), `critic` (the CPU-lane
        /// critic took the GPU while its session waits on it), `aged` (held mid-turn, but loaded at
        /// least `min_residency_s` and nothing else fitted), `idle` (`idle_unload_s`), `config`
        /// (its settings changed), `grow` (a call needs a larger KV pool), `shrink` (its pool stayed
        /// nearly empty), `experts_to_ram` (its pool grows and a mixture-of-experts model keeps
        /// more layers' experts in RAM, `--n-cpu-moe`, so every layer stays on the GPU),
        /// `experts_to_gpu` (its pool shrinks and experts come back to the GPU), `promote` (it ran on the CPU while the GPU was idle), `request`
        /// (`models.unload` or a model test), `yield` (a waiting agent gave
        /// its KV cells to another agent on the same model), `stopped` (the session was stopped),
        /// `budget` (the free memory measured changed), or `crashed` (its server stopped serving:
        /// it was retired or automatic loading was paused, and `detail` says how it
        /// ended). Clients word reasons they do not know from their name.
        pub reason: String,
        /// Whether it happened; when not, `detail` says why.
        pub ok: bool,
        /// More about it: the model an eviction made room for, a load's placement, or the error.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub detail: Option<String>,
        pub seconds: f64,
        /// Bytes moved: slot state written or read, or the memory a load took. For `set_budget`,
        /// the VRAM budget.
        #[ts(type = "number")]
        pub bytes: u64,
    }
);

wire_float!(
    /// A local model swapped out or in.
    pub struct ModelSwap {
        pub model_id: String,
        /// Out: saving the slots and stopping the server. In: starting the server.
        pub seconds: f64,
        /// Out: bytes of slot state written to disk. In: memory the model took.
        #[ts(type = "number")]
        pub bytes: u64,
        /// Out: slots saved. In: saved slots waiting to be restored on their agents' next calls.
        pub slots: u32,
        /// Out: `room` (another model needed the memory), `idle`, `config` (its settings
        /// changed), `grow` (a call needs a larger KV pool), `shrink` (its pool stayed nearly empty),
        /// `promote` (it ran on the CPU while the
        /// GPU was idle and restarts on the GPU), `request` (`models.unload`), or `crashed` (its
        /// server exited on its own; nothing was saved). In: `swap` (it
        /// replaced a model) or `restore` (it came back with saved slots). `model.residency` says
        /// in more detail why each move happened.
        pub reason: String,
    }
);

wire!(
    /// A download and how far it has got.
    pub struct DownloadJob {
        pub job_id: String,
        pub repo: String,
        pub revision: String,
        /// The quantisation, `safetensors`, or the file asked for.
        pub variant: String,
        /// What to use in `[[models.catalog]]` or `--model` once it is done, such as
        /// `llamacpp:Qwen3-8B-Q4_K_M`.
        pub model: String,
        pub files: Vec<String>,
        /// The folder the files go in.
        pub dir: String,
        /// The file being downloaded.
        pub file: Option<String>,
        #[ts(type = "number")]
        pub file_done_bytes: u64,
        #[ts(type = "number")]
        pub file_total_bytes: u64,
        /// Across every file.
        #[ts(type = "number")]
        pub done_bytes: u64,
        #[ts(type = "number")]
        pub total_bytes: u64,
        #[ts(type = "\"running\" | \"done\" | \"failed\" | \"cancelled\"")]
        pub state: String,
        /// Why it failed.
        pub message: Option<String>,
    }
);
