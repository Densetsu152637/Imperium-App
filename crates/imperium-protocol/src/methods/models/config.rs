use super::*;

method!(
    /// `models.config`: every local model's llama.cpp settings and every model-table row's
    /// settings, as saved from the app and as they take effect.
    pub ModelConfig("models.config"): ModelConfigParams => ModelConfigResult
);

method!(
    /// `models.set_config`: saves model settings to the app's settings file and applies them.
    /// Each update replaces that model's saved settings whole; models not named keep theirs.
    pub ModelSetConfig("models.set_config"): ModelSetConfigParams => ModelConfigResult
);

wire_default!(
    pub struct ModelConfigParams {}
);

wire_float!(
    pub struct ModelConfigResult {
        /// Models found in `models.folders`, in id order.
        pub local: Vec<LocalModelConfig>,
        /// Rows of the model table, in table order.
        pub table: Vec<TableModelConfig>,
        /// What a local model gets for each setting it does not set.
        pub defaults: LocalLaunchEffective,
        /// KV cache types llama-server accepts for `cache_type_k` and `cache_type_v`.
        pub cache_types: Vec<String>,
        /// The file saved settings are written to.
        pub file: String,
        /// Specs of the models the user hid (`models.hidden`), which agents' `list_models` leaves
        /// out.
        #[serde(default)]
        pub hidden: Vec<String>,
        /// Specs of the models the user switched off (`models.disabled`); a model-table row
        /// whose spec is listed is off whatever its own `enabled` says.
        #[serde(default)]
        pub disabled: Vec<String>,
        /// `models.default`, the model new sessions use, as a spec; null when none is set. A
        /// default model cannot be switched off.
        #[serde(default)]
        pub default_model: Option<String>,
    }
);

wire!(
    /// A local model's llama.cpp settings.
    pub struct LocalModelConfig {
        /// The id in `models.local`.
        pub id: String,
        #[ts(type = "\"llamacpp\" | \"vllm\" | \"cursus\"")]
        pub runtime: String,
        /// What the app's settings file sets; null fields take the effective value from elsewhere.
        pub saved: LocalLaunchSettings,
        /// What the model is started with.
        pub effective: LocalLaunchEffective,
        /// Memory the model needs with the effective settings and its KV pool at its ceiling.
        #[ts(type = "number")]
        pub required_bytes: u64,
        /// The part of `required_bytes` that is the KV cache pool, at its ceiling
        /// (`effective.pool_max` tokens), not at the size it starts with.
        #[ts(type = "number")]
        pub kv_pool_bytes: u64,
        /// How it would load on this machine when nothing else is loaded.
        #[ts(type = "\"gpu\" | \"gpu (experts in RAM)\" | \"partial\" | \"cpu\" | \"none\"")]
        pub placement: String,
        pub loaded: bool,
        /// Loaded with other settings: the new ones apply once no session is using it.
        pub reload_pending: bool,
        /// Pinned to the CPU lane by `placement = "cpu"` in the model table.
        pub cpu_lane: bool,
        /// The context the model was trained for, from its header.
        #[ts(type = "number | null")]
        pub context_length: Option<u64>,
        /// What the model's own metadata says (its GGUF header, a vision projector, a Hugging Face
        /// model card beside it); agents read it after the user's card.
        #[serde(default)]
        pub metadata_card: String,
        /// The draft model in use (loaded) or that would be used when the model loads; null when
        /// none is configured or it cannot be used.
        #[serde(default)]
        pub draft_in_use: Option<String>,
        /// Why a configured draft model is not used: the model loads without it. `required_bytes`
        /// counts the draft only while it is used.
        #[serde(default)]
        pub draft_notice: Option<String>,
        /// False when the user switched the model off (`models.disabled`).
        #[serde(default = "yes")]
        pub enabled: bool,
        /// Size of the model's weights on disk, which is what loading them takes.
        #[serde(default)]
        #[ts(type = "number")]
        pub weights_bytes: u64,
        /// Layers the model has, when its header says.
        #[serde(default)]
        pub layers: Option<u32>,
        /// Layers the planner puts on the GPU with the effective settings, when it can place the
        /// model at all (null otherwise).
        #[serde(default)]
        pub gpu_layers: Option<u32>,
        /// VRAM the model would take with the effective settings, weights and KV pool included;
        /// 0 when it cannot be placed. An estimate beside what is loaded now.
        #[serde(default)]
        #[ts(type = "number")]
        pub vram_bytes: u64,
        /// System RAM the model would take with the effective settings; 0 when it cannot be placed.
        #[serde(default)]
        #[ts(type = "number")]
        pub ram_bytes: u64,
        /// Layers whose expert tensors the planner keeps in RAM with the effective settings
        /// (`cpu_moe_layers`, `auto` resolved); absent for none or a dense model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub cpu_moe_layers: Option<u32>,
        /// The expert tensors' bytes in all, for a mixture-of-experts model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub expert_bytes: Option<u64>,
        /// Layers with experts (from the first that has them).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub expert_layers: Option<u32>,
    }
);

wire_copy!(
    /// `moe_context_policy`: what gives way for a mixture-of-experts model's KV pool.
    #[serde(rename_all = "snake_case")]
    pub enum MoeContextPolicy {
        /// Decode speed first: the context ceiling stops before more experts move to RAM.
        Speed,
        /// Context first (the default): the ceiling grows, spilling experts to RAM.
        Context,
        /// The full context window with only the memory really used reserved, the rest left to
        /// experts; the model restarts when a call needs more, or while idle.
        Balanced,
    }
);

wire_copy!(
    /// `cpu_moe_layers`: `"off"`, `"auto"`, or a number of layers (0 is off).
    #[serde(untagged)]
    pub enum CpuMoeLayers {
        Mode(CpuMoeMode),
        Layers(u32),
    }
);

wire_copy!(
    #[serde(rename_all = "snake_case")]
    pub enum CpuMoeMode {
        Off,
        Auto,
    }
);

wire_default!(
    /// Per-model llama.cpp settings; a null field takes the default.
    pub struct LocalLaunchSettings {
        /// Display name shown instead of the id; null shows the id.
        #[serde(default)]
        pub alias: Option<String>,
        /// The model card: what the model is good at and notes, which agents read when they choose
        /// a model to delegate to; added to `metadata_card`.
        #[serde(default)]
        pub card: Option<String>,
        /// Most tokens one agent may use (vLLM `--max-model-len`), capped to what the model was
        /// trained for and what fits in memory. Ignored when `context_auto` is true.
        #[serde(default)]
        pub context: Option<u32>,
        /// Size the context automatically (`context = "auto"`): the most the model was trained for
        /// that fits in memory. False with a null `context` takes the default.
        #[serde(default)]
        pub context_auto: bool,
        /// Fixes the tokens of KV cache shared by every slot (`--ctx-size`), at least `context`;
        /// null lets the pool start small and grow on demand.
        #[serde(default)]
        pub pool_tokens: Option<u32>,
        /// Calls the server runs at once (`--parallel`; vLLM `--max-num-seqs`).
        #[serde(default)]
        pub slots: Option<u32>,
        /// `--cache-type-k`, one of `cache_types`.
        #[serde(default)]
        pub cache_type_k: Option<String>,
        /// `--cache-type-v`, one of `cache_types`; a quantised type needs flash attention.
        #[serde(default)]
        pub cache_type_v: Option<String>,
        /// `--flash-attn`.
        #[serde(default)]
        #[ts(type = "\"auto\" | \"on\" | \"off\" | null")]
        pub flash_attn: Option<String>,
        /// Most layers placed on the GPU; the planner may place fewer.
        #[serde(default)]
        pub max_gpu_layers: Option<u32>,
        /// Mixture-of-experts models: layers whose expert tensors stay in RAM (`--n-cpu-moe`):
        /// `"auto"` (the default: the scheduler keeps the fewest there that let the rest and the
        /// KV pool fit the GPU, and moves them as the pool and free memory change), `"off"`, or a
        /// fixed number.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub cpu_moe_layers: Option<CpuMoeLayers>,
        /// Mixture-of-experts models: `"context"` (the default) lets the KV pool and context
        /// ceiling grow by moving experts to RAM; `"speed"` stops them where the next expert layer
        /// would move; `"balanced"` keeps the ceiling but reserves what is used. A fixed `pool_tokens` or an explicit `context` always wins.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub moe_context_policy: Option<MoeContextPolicy>,
        /// Longest a call waits for a slot or for room to load the model.
        #[serde(default)]
        #[ts(type = "number | null")]
        pub max_wait_s: Option<u64>,
        /// Most tokens one reply may generate before it is retried without a cap; 0 means no cap.
        #[serde(default)]
        pub max_output_tokens: Option<u32>,
        /// Arguments added after `runtime.llamacpp.extra_args` (or `runtime.vllm.extra_args`).
        #[serde(default)]
        pub extra_args: Option<Vec<String>>,
        /// The id of an installed local model that drafts tokens for this one (speculative
        /// decoding); null uses no draft. A smaller model with the same tokenizer family; llama.cpp
        /// models only.
        #[serde(default)]
        pub draft_model: Option<String>,
        /// Most tokens the draft proposes per step; null keeps llama.cpp's default. Needs
        /// `draft_model`.
        #[serde(default)]
        pub draft_max: Option<u32>,
        /// Fewest tokens the draft proposes per step; null keeps llama.cpp's default. Needs
        /// `draft_model`.
        #[serde(default)]
        pub draft_min: Option<u32>,
        /// Layers of the draft placed on the GPU; 0 keeps it in RAM, null leaves llama.cpp's `auto`. Needs
        /// `draft_model`.
        #[serde(default)]
        pub draft_gpu_layers: Option<u32>,
    }
);

wire!(
    /// The llama.cpp settings a local model is started with.
    pub struct LocalLaunchEffective {
        /// Most tokens one agent may use; 0 in `defaults` when the default is `auto`, which is
        /// sized per model.
        pub context: u32,
        /// The context is sized automatically.
        #[serde(default)]
        pub context_auto: bool,
        /// The KV pool the model starts with (or is running with), or the fixed pool.
        pub pool_tokens: u32,
        /// The most the pool may grow to: the tokens the memory estimate's KV cache is worked out
        /// for. The fixed pool when a setting fixes it. 0 in a `models.config` row whose model does
        /// not say how big its KV cache is per token (the estimate then does not depend on it).
        #[serde(default)]
        pub pool_max: u32,
        /// A setting fixes the pool, so it never grows.
        #[serde(default)]
        pub pool_fixed: bool,
        /// The pool no setting fixes starts at the context ceiling (`runtime.llamacpp.initial_pool`
        /// is `auto`), so one agent's calls never restart the model to grow it; only several agents
        /// filling it together may, up to `pool_max`. Absent when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pub pool_start_auto: bool,
        /// The fixed pool did not fit beside the weights on the GPU and was cut to `pool_tokens`,
        /// so the layers stay on the GPU.
        #[serde(default)]
        pub pool_clamped: bool,
        pub slots: u32,
        pub cache_type_k: String,
        pub cache_type_v: String,
        #[ts(type = "\"auto\" | \"on\" | \"off\"")]
        pub flash_attn: String,
        /// Absent: as many as the planner fits.
        pub max_gpu_layers: Option<u32>,
        /// `cpu_moe_layers` in effect (`auto` by default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub cpu_moe_layers: Option<CpuMoeLayers>,
        /// `moe_context_policy` in effect (`context` by default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub moe_context_policy: Option<MoeContextPolicy>,
        #[ts(type = "number")]
        pub max_wait_s: u64,
        pub max_output_tokens: u32,
        /// Every extra argument, the global ones first.
        pub extra_args: Vec<String>,
        /// The draft model configured for speculative decoding, if any.
        #[serde(default)]
        pub draft_model: Option<String>,
        #[serde(default)]
        pub draft_max: Option<u32>,
        #[serde(default)]
        pub draft_min: Option<u32>,
        #[serde(default)]
        pub draft_gpu_layers: Option<u32>,
    }
);

wire_float!(
    /// A model-table row's settings.
    pub struct TableModelConfig {
        pub id: String,
        /// `<endpoint>:<model>`.
        pub spec: String,
        #[ts(type = "\"local\" | \"cloud\"")]
        pub location: String,
        /// False when the row names an endpoint that is not configured.
        pub endpoint_configured: bool,
        /// What the app's settings file sets; null fields keep the row's value from the config.
        pub saved: TableModelSettings,
        pub effective: TableModelEffective,
    }
);

wire_float!(
    /// Settings the app may change on a model-table row; a null field keeps the row's own value.
    #[derive(Default)]
    pub struct TableModelSettings {
        /// Display name shown instead of the id; null keeps the row's own `alias`.
        #[serde(default)]
        pub alias: Option<String>,
        /// The model card agents read when they choose a model; null keeps the row's own `card`.
        #[serde(default)]
        pub card: Option<String>,
        /// False leaves the row out of routing.
        #[serde(default)]
        pub enabled: Option<bool>,
        #[serde(default)]
        #[ts(type = "\"basic\" | \"standard\" | \"strong\" | \"frontier\" | null")]
        pub tier: Option<String>,
        #[serde(default)]
        pub tags: Option<Vec<String>>,
        /// Tokens the model reads per request.
        #[serde(default)]
        pub context_window: Option<u32>,
        /// Set both prices or neither.
        #[serde(default)]
        pub input_usd_per_mtok: Option<f64>,
        #[serde(default)]
        pub output_usd_per_mtok: Option<f64>,
    }
);

wire_float!(
    /// A model-table row as routing uses it.
    pub struct TableModelEffective {
        /// The display name in effect, if any.
        #[serde(default)]
        pub alias: Option<String>,
        /// The model card in effect, if any.
        #[serde(default)]
        pub card: Option<String>,
        pub enabled: bool,
        #[ts(type = "\"basic\" | \"standard\" | \"strong\" | \"frontier\"")]
        pub tier: String,
        pub tags: Vec<String>,
        pub context_window: Option<u32>,
        pub input_usd_per_mtok: Option<f64>,
        pub output_usd_per_mtok: Option<f64>,
    }
);

wire_float!(
    #[derive(Default)]
    pub struct ModelSetConfigParams {
        #[serde(default)]
        pub local: Vec<LocalModelUpdate>,
        #[serde(default)]
        pub table: Vec<TableModelUpdate>,
        /// Replaces `models.hidden`, the specs of the models the user hid; null leaves it alone.
        #[serde(default)]
        pub hidden: Option<Vec<String>>,
        /// Replaces `models.disabled`, the specs of the models the user switched off ("Use this
        /// model"); null leaves it alone. Refused when it would disable the default model.
        #[serde(default)]
        pub disabled: Option<Vec<String>>,
        /// Check and compute the result without saving or applying anything.
        #[serde(default)]
        pub dry_run: bool,
    }
);

wire!(
    /// New saved settings for one local model; all-null settings remove its saved settings.
    pub struct LocalModelUpdate {
        pub id: String,
        pub settings: LocalLaunchSettings,
    }
);

wire_float!(
    /// New saved settings for one model-table row; all-null settings remove its saved settings.
    pub struct TableModelUpdate {
        pub id: String,
        pub settings: TableModelSettings,
    }
);
