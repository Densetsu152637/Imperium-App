use super::*;

method!(
    /// `models.list`: the model table that delegation rules and `spawn_agent` refer to.
    pub ModelList("models.list"): ModelListParams => ModelListResult
);

wire_default!(
    pub struct ModelListParams {}
);

wire_float!(
    pub struct ModelListResult {
        pub models: Vec<ModelRow>,
        /// `routing.prefer`: how ties between suitable models are broken.
        #[ts(type = "\"cheapest\" | \"local\" | \"cloud\"")]
        pub prefer: String,
        /// Number of `[[routing.rules]]` entries.
        pub rules: u32,
    }
);

wire_float!(
    /// One row of the model table.
    pub struct ModelRow {
        pub id: String,
        /// `<endpoint>:<model>`.
        pub spec: String,
        /// The display name set for the row (its `alias`, or the app's override), shown instead of
        /// the id; the id is what rules, agents and `--model` use.
        #[serde(default)]
        pub alias: Option<String>,
        #[ts(type = "\"local\" | \"cloud\"")]
        pub location: String,
        #[ts(type = "\"basic\" | \"standard\" | \"strong\" | \"frontier\"")]
        pub tier: String,
        pub tags: Vec<String>,
        pub input_usd_per_mtok: Option<f64>,
        pub output_usd_per_mtok: Option<f64>,
        /// False when the row names an endpoint that is not configured.
        pub endpoint_configured: bool,
        /// The row's `context_window`, in tokens, when configured.
        #[serde(default)]
        pub context_window: Option<u32>,
        /// False when the row is switched off and left out of routing.
        pub enabled: bool,
        /// Whether the model can reason, so sessions on it send their effort: the row's
        /// `reasoning` setting or tags, a local model's chat template, or a known model name.
        #[serde(default)]
        pub reasoning: bool,
    }
);

method!(
    /// `models.local`: models found in `models.folders`, the hardware they are planned against, and
    /// which are loaded.
    pub LocalModelList("models.local"): LocalModelListParams => LocalModelListResult
);

wire_default!(
    pub struct LocalModelListParams {}
);

wire_float!(
    pub struct LocalModelListResult {
        /// False when no `models.folders` are configured.
        pub enabled: bool,
        /// Every folder scanned: `models.folders` and the download folder.
        pub folders: Vec<String>,
        /// `models.folders` alone, the folders `models.remove_folder` can remove.
        #[serde(default)]
        pub configured_folders: Vec<String>,
        /// `models.default`: the model new sessions use, when set.
        #[serde(default)]
        pub default_model: Option<String>,
        /// Why `models.default` is skipped: the installed llama.cpp cannot run the model it names. The
        /// setting is kept; absent once the model can run or another default is chosen.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub default_notice: Option<String>,
        pub models: Vec<LocalModelRow>,
        /// Files that looked like models but could not be used, with the reason.
        pub skipped: Vec<SkippedModel>,
        pub hardware: Option<HardwareInfo>,
        pub runtime: Option<RuntimeInfo>,
        /// `models.local.enabled`: the global switch. False (the default for a new setup) means no
        /// local model is routed to, picked for a session, started, downloaded or installed; the
        /// models below are still listed, each `enabled` showing its own switch. A model runs only
        /// when this and its own switch are both on. A daemon older than protocol 0.70 does not send
        /// it; clients then read it as on.
        #[serde(default = "local_enabled_default")]
        pub local_enabled: bool,
    }
);

fn local_enabled_default() -> bool {
    true
}

wire_float!(
    /// A GGUF model found in a model folder.
    pub struct LocalModelRow {
        /// Use as `<runtime>:<id>` (`llamacpp:` or `vllm:`) in `[[models.catalog]]`.
        pub id: String,
        /// The display name set for the model (`runtime.llamacpp.models."<id>".alias`), shown
        /// instead of the id.
        #[serde(default)]
        pub alias: Option<String>,
        /// Whether the model can reason: its `reasoning` setting, else its chat template (a
        /// thinking switch, think tags, or `reasoning_effort`), else its name.
        #[serde(default)]
        pub reasoning: bool,
        /// `llamacpp` for GGUF files, `vllm` for Hugging Face folders, `cursus` for Cursus safetensors.
        #[ts(type = "\"llamacpp\" | \"vllm\" | \"cursus\"")]
        pub runtime: String,
        pub path: String,
        /// The repository it came from, such as `unsloth/Qwen3-8B-GGUF`, from the Hugging Face
        /// cache or the `<publisher>/<repo>` folders above the file.
        #[serde(default)]
        pub repo: Option<String>,
        /// The multimodal projector paired with it, which lets it read images.
        #[serde(default)]
        pub mmproj: Option<String>,
        /// Why it cannot be used on this machine, when it cannot (such as vLLM models off Linux, or
        /// a model the installed llama.cpp is too old for), with what to do about it.
        #[serde(default)]
        pub problem: Option<String>,
        /// Why automatic loading is paused and how to retry it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub recovery: Option<String>,
        /// Why the model reads as one whose refusals were removed (abliterated, uncensored), such as
        /// `the file name says "abliterated"`: it never decides auto-mode permissions unless the user
        /// allows it. Absent when nothing says so.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub refusals_removed: Option<String>,
        pub architecture: Option<String>,
        pub quantization: Option<String>,
        pub parts: u32,
        #[ts(type = "number")]
        pub size_bytes: u64,
        #[ts(type = "number | null")]
        pub context_length: Option<u64>,
        /// Memory needed with the model's KV pool and settings.
        #[ts(type = "number")]
        pub required_bytes: u64,
        /// How the model would load on this machine when nothing else is loaded; `gpu (experts in
        /// RAM)` when `cpu_moe_layers` keeps expert tensors out of the GPU.
        #[ts(type = "\"gpu\" | \"gpu (experts in RAM)\" | \"partial\" | \"cpu\" | \"none\"")]
        pub placement: String,
        /// Layers on the GPU: the loaded server's, else what loading it now would give (the
        /// planner's estimate under its settings, beside the models loaded).
        pub gpu_layers: Option<u32>,
        /// VRAM it holds (loaded) or would take if loaded now, weights and KV pool included.
        #[serde(default)]
        #[ts(type = "number")]
        pub vram_bytes: u64,
        /// System RAM it holds (loaded, prompt cache included) or would take if loaded now.
        #[serde(default)]
        #[ts(type = "number")]
        pub ram_bytes: u64,
        /// Layers the model has, when its header says.
        #[serde(default)]
        pub layers: Option<u32>,
        /// A fixed `pool_tokens` did not fit beside the weights on the GPU, so the pool was cut to
        /// what fits (`pool_tokens`) to keep the layers on the GPU.
        #[serde(default)]
        pub pool_clamped: bool,
        pub loaded: bool,
        pub slots: u32,
        pub slots_in_use: u32,
        /// Calls waiting for a slot on this model.
        pub queued: u32,
        /// Pinned to the CPU lane by `placement = "cpu"` in the model table: served with no GPU
        /// layers, in system RAM only.
        #[serde(default)]
        pub cpu_lane: bool,
        /// How fast the model has generated in its recent calls, in tokens per second; absent
        /// before a call finished since the daemon started.
        #[serde(default)]
        pub tokens_per_s: Option<f64>,
        /// Most tokens one agent may use: what the model was trained for, its configured limit,
        /// and what fits in memory, whichever is least. Compaction is planned against it. `null`
        /// when it is unknown: an `auto` context that was never sized.
        #[serde(default)]
        pub context: Option<u32>,
        /// `context` is sized automatically (the `auto` setting) rather than configured.
        #[serde(default)]
        pub context_auto: bool,
        /// Tokens of KV cache shared by the model's slots: what the server reserves (or would
        /// start with). It starts small and grows on demand up to `context`.
        #[serde(default)]
        pub pool_tokens: u32,
        /// Of those, tokens reserved by calls running now.
        #[serde(default)]
        pub pool_reserved_tokens: u32,
        /// False when the model may not be used: the user switched it off ("Use this model" in the
        /// model configuration dialog, `models.disabled`), or local models are off
        /// (`models.local.enabled`, see [`LocalModelListResult::local_enabled`]), or the installed
        /// llama.cpp is too old for it (`problem` says so). It is not routed to, offered to agents,
        /// or selectable.
        #[serde(default = "yes")]
        pub enabled: bool,
        /// The model's own switch alone, whatever the global one says: false when the user switched
        /// this model off. A model runs when `own_enabled` and the global switch are both on and it
        /// has no `problem`.
        #[serde(default = "yes")]
        pub own_enabled: bool,
        /// The runtime's overhead beside the weights and the KV cache, as the planner works it out
        /// at a context of `n` tokens: `max(512 MiB, overhead_base_bytes + overhead_bytes_per_token
        /// × n)`. Absent when the header gives neither the embedding width nor the vocabulary (the
        /// overhead is then a flat 512 MiB).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub overhead_base_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub overhead_bytes_per_token: Option<u64>,
        /// Layers whose expert tensors stay in RAM (`--n-cpu-moe`): what the loaded server uses, or
        /// what loading it now would (its `cpu_moe_layers` setting, `auto` resolved). Absent for
        /// none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub cpu_moe_layers: Option<u32>,
        /// Mixture-of-experts models: the expert tensors' bytes in all (`blk.<n>.ffn_*_exps`,
        /// from the GGUF tensor table; for a Hub variant, the share one header showed applied to its
        /// size), the first layer that has them and how many layers do, from it on. A layer's share
        /// is `expert_bytes / expert_layers`; `--n-cpu-moe N` keeps those of layers `0..N` in RAM.
        /// Absent for a dense model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub expert_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub expert_first_layer: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub expert_layers: Option<u32>,
        /// Estimated KV cache, in bytes, at `kv_context` tokens with an f16 cache; absent when it
        /// could not be worked out (`kv_reason` says why).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub kv_bytes: Option<u64>,
        /// The context length `kv_bytes` is for.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kv_context: Option<u32>,
        /// KV bytes each token of context adds in the layers with full attention, per cache type,
        /// to work out the cache at another context length: `full × context + window ×
        /// min(context, kv_window)`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kv_bytes_per_token: Option<KvBytesPerToken>,
        /// Sliding-window attention: the window in tokens, when some layers use one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kv_window: Option<u32>,
        /// KV bytes per token of the sliding-window layers, which hold at most `kv_window` tokens.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kv_window_bytes_per_token: Option<KvBytesPerToken>,
        /// `exact` when computed from the model's own attention layout, `estimate` when an
        /// attention kind the daemon does not model was counted as full attention.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kv_estimate: Option<KvEstimate>,
        /// Why there is no KV estimate, or what it leaves out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub kv_reason: Option<String>,
    }
);

wire!(
    pub struct SkippedModel {
        pub path: String,
        pub reason: String,
    }
);

wire!(
    pub struct HardwareInfo {
        pub gpus: Vec<GpuInfo>,
        #[ts(type = "number")]
        pub ram_total_bytes: u64,
        #[ts(type = "number")]
        pub ram_available_bytes: u64,
        pub cpu_cores: u32,
        pub unified_memory: bool,
        /// Some values come from `[hardware]` settings rather than the probe.
        pub overridden: bool,
        /// Memory local models may use: free VRAM, and free RAM less the headroom.
        #[ts(type = "number")]
        pub budget_vram_bytes: u64,
        #[ts(type = "number")]
        pub budget_ram_bytes: u64,
        /// Free space on the drive holding `models.download_dir` (the nearest folder of it that
        /// exists), when it could be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub download_dir_free_bytes: Option<u64>,
        /// The budget a model to download is judged against (`models.hf_files` and
        /// `models.recommend` use exactly this): the total VRAM of the GPUs models are planned on,
        /// and the total RAM less `runtime.llamacpp.ram_headroom_mb`, not net of what is loaded.
        /// With `unified_memory` the GPU shares the RAM figure and the VRAM figure is not used.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub budget_total_vram_bytes: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub budget_total_ram_bytes: Option<u64>,
    }
);

wire!(
    pub struct GpuInfo {
        pub name: String,
        pub vendor: String,
        #[ts(type = "number")]
        pub vram_total_bytes: u64,
        #[ts(type = "number")]
        pub vram_free_bytes: u64,
    }
);

wire!(
    pub struct RuntimeInfo {
        /// The llama.cpp build in use, such as `windows-x64-cuda13`; `custom` for your own
        /// `llama-server`, `detected` for one found on this machine.
        pub pack: String,
        pub server_path: String,
        pub installed: bool,
        pub llama_cpp_ref: String,
        /// `runtime.llamacpp.auto_install`: with none installed, the official build is offered for
        /// download the first time a model is loaded; it waits for the user's yes.
        #[serde(default)]
        pub auto_install: bool,
    }
);
