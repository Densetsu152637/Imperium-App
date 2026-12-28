//! Decides whether a model fits in the memory that is free, and how to split it between GPU and
//! system memory:
//!
//! ```text
//! required = weights + kv_bytes_per_token × pool_tokens + runtime_overhead
//! ```

use imperium_config::{CpuMoeLayers, DraftLaunch, ModelLaunch};

use crate::hardware::Hardware;
use crate::scan::LocalModel;
use crate::tuning::{TunedSettings, UserSet, quantised};

/// Compute buffers and runtime state llama.cpp needs beyond weights and KV cache.
pub const RUNTIME_OVERHEAD_BYTES: u64 = 512 * 1024 * 1024;
/// The fixed part of [`runtime_overhead`]: the GPU runtime's context and small buffers.
pub const BASE_OVERHEAD_BYTES: u64 = 256 * 1024 * 1024;
/// Tokens llama.cpp computes in one step (`--ubatch-size`, its default), which sizes the logits
/// buffer.
const UBATCH_TOKENS: u64 = 512;
/// Bytes of compute buffer per token of context per unit of embedding width: f32 working
/// buffers that scale with the context (attention, the flash-attention tiles, the K and V views),
/// counted twice to stay on the safe side.
const CONTEXT_BUFFER_BYTES: u64 = 2 * 4;

/// What llama.cpp needs beside the weights and the KV cache for a context of `context` tokens:
/// a base, the logits of one step (`ubatch × vocabulary × 4` bytes), and buffers that grow with
/// the context (`context × embedding × 8` bytes). It never plans below the flat
/// [`RUNTIME_OVERHEAD_BYTES`], and is that flat figure when the header gives neither the
/// embedding width nor the vocabulary. [`Footprint::calibrated`] corrects it per model and
/// split from measurements.
pub fn runtime_overhead(context: u64, embedding: Option<u64>, vocab: Option<u64>) -> u64 {
    let Some((base, per_token)) = overhead_terms(embedding, vocab) else {
        return RUNTIME_OVERHEAD_BYTES;
    };
    base.saturating_add(context.saturating_mul(per_token))
        .max(RUNTIME_OVERHEAD_BYTES)
}

/// The two terms of [`runtime_overhead`], for a client to work it out at any context as
/// `max(RUNTIME_OVERHEAD_BYTES, base + per_token × context)`: the base (the fixed part and the
/// logits of one step) and the bytes each token of context adds. `None` when the header gives
/// neither the embedding width nor the vocabulary (the overhead is then the flat figure).
pub fn overhead_terms(embedding: Option<u64>, vocab: Option<u64>) -> Option<(u64, u64)> {
    let (Some(embedding), Some(vocab)) = (embedding, vocab) else {
        return None;
    };
    let logits = UBATCH_TOKENS.saturating_mul(vocab).saturating_mul(4);
    Some((
        BASE_OVERHEAD_BYTES.saturating_add(logits),
        embedding.saturating_mul(CONTEXT_BUFFER_BYTES),
    ))
}

/// The logits buffer a micro-batch of `ubatch` tokens needs beyond the one the overhead assumes.
fn ubatch_extra_bytes(ubatch: u64, vocab: Option<u64>) -> u64 {
    ubatch
        .saturating_sub(UBATCH_TOKENS)
        .saturating_mul(vocab.unwrap_or(0))
        .saturating_mul(4)
}

/// Assumed when a header lacks what the KV estimate needs: a fifth of the weights.
pub(crate) const UNKNOWN_KV_FRACTION: f64 = 0.2;
/// Layers assumed for a model whose header has not been read (one not downloaded yet), so a
/// GPU and RAM split can still be estimated.
const ASSUMED_LAYERS: u32 = 32;

/// Memory available to new models.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Budget {
    pub vram_bytes: u64,
    pub ram_bytes: u64,
    /// GPU and CPU share `ram_bytes`.
    pub unified: bool,
}

impl Budget {
    /// Memory free on `hardware`, keeping `ram_headroom_bytes` of RAM for everything else.
    pub fn of(hardware: &Hardware, ram_headroom_bytes: u64) -> Self {
        Budget {
            vram_bytes: hardware.vram_free_bytes(),
            ram_bytes: hardware
                .ram_available_bytes
                .saturating_sub(ram_headroom_bytes),
            unified: hardware.unified_memory,
        }
    }

    /// Memory `hardware` has in all, keeping `ram_headroom_bytes` of RAM for everything else:
    /// what a model could use with nothing else loaded, for choosing what to download.
    pub fn total(hardware: &Hardware, ram_headroom_bytes: u64) -> Self {
        Budget {
            vram_bytes: hardware.vram_total_bytes(),
            ram_bytes: hardware.ram_total_bytes.saturating_sub(ram_headroom_bytes),
            unified: hardware.unified_memory,
        }
    }
}

/// A mixture-of-experts model's expert tensors, and how many layers keep them in system RAM
/// (llama.cpp's `--n-cpu-moe`, counted from the first layer). Experts are what is left of a
/// layer that a token mostly does not use, so keeping them in RAM costs less speed than moving
/// whole layers off the GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Experts {
    /// Expert bytes of one layer that has experts (their average over the layers).
    pub per_layer_bytes: u64,
    /// The first layer with experts (dense layers may come first).
    pub first_layer: u32,
    /// Layers with experts, from `first_layer` on.
    pub layers: u32,
    /// The setting: none, the fewest that fit (`auto`), or a number.
    pub in_ram: CpuMoeLayers,
}

impl Experts {
    /// The experts of a GGUF header's tensor table. A split model's first part lists only its
    /// own tensors, so the layers it lists give the average and every layer from the first
    /// with experts to the last is counted.
    pub fn of_info(info: &crate::gguf::GgufInfo, in_ram: CpuMoeLayers) -> Self {
        let with: Vec<(usize, u64)> = info
            .expert_layer_bytes
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, bytes)| *bytes > 0)
            .collect();
        let Some(&(first, _)) = with.first() else {
            return Experts::default();
        };
        let total = info
            .block_count
            .and_then(|layers| usize::try_from(layers).ok())
            .unwrap_or(info.expert_layer_bytes.len())
            .max(info.expert_layer_bytes.len());
        let sum: u64 = with.iter().map(|(_, bytes)| bytes).sum();
        Experts {
            per_layer_bytes: sum / with.len() as u64,
            first_layer: u32::try_from(first).unwrap_or(u32::MAX),
            layers: u32::try_from(total.saturating_sub(first)).unwrap_or(u32::MAX),
            in_ram,
        }
    }

    /// Expert bytes of every layer.
    pub fn total_bytes(&self) -> u64 {
        self.per_layer_bytes.saturating_mul(u64::from(self.layers))
    }

    /// Expert bytes of the first `layers` layers, those `--n-cpu-moe <layers>` keeps in RAM.
    pub fn bytes_in_first(&self, layers: u32) -> u64 {
        let with = layers.saturating_sub(self.first_layer).min(self.layers);
        self.per_layer_bytes.saturating_mul(u64::from(with))
    }

    /// Layers whose experts are on the GPU when the first `in_ram` layers keep theirs in RAM.
    pub fn on_gpu(&self, in_ram: u32) -> u32 {
        self.layers
            .saturating_sub(in_ram.saturating_sub(self.first_layer))
    }

    /// The most layers it makes sense to count: through the last with experts.
    pub fn last(&self) -> u32 {
        self.first_layer.saturating_add(self.layers)
    }
}

/// How a model would be loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    /// Layers offloaded to the GPU (`-ngl`); every layer when it fits entirely.
    pub gpu_layers: u32,
    pub all_layers_on_gpu: bool,
    pub vram_bytes: u64,
    pub ram_bytes: u64,
    pub required_bytes: u64,
    /// Layers whose experts stay in RAM (`--n-cpu-moe`); 0 for none.
    pub cpu_moe_layers: u32,
}

/// The memory of a draft model loaded beside a model for speculative decoding. The planner does
/// not choose its split between GPU and RAM: `draft_gpu_layers` and the CPU lane do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DraftMemory {
    /// Weights, KV cache and compute buffers of the draft; 0 when there is no draft.
    pub bytes: u64,
    /// The part of `bytes` kept in RAM: all of it on the CPU lane or with `draft_gpu_layers = 0`,
    /// the share of layers left off the GPU with a partial `draft_gpu_layers`, else 0.
    pub ram_bytes: u64,
}

/// What loading a model needs at a given context and slot count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Footprint {
    pub weights_bytes: u64,
    /// The KV cache of the pool, and a hybrid mixture-of-experts model's recurrent state.
    pub kv_bytes: u64,
    pub layers: Option<u32>,
    /// Most layers the settings let the GPU take.
    pub max_gpu_layers: Option<u32>,
    /// The draft model that runs beside it, if one is used.
    pub draft: DraftMemory,
    /// Compute buffers and runtime state beyond weights and KV cache: [`RUNTIME_OVERHEAD_BYTES`],
    /// moved by [`Footprint::calibrated`] when measured memory has shown the estimate off.
    pub overhead_bytes: u64,
    /// Mixture-of-experts expert tensors and the setting that keeps some in RAM.
    pub experts: Experts,
    /// The part of `weights_bytes` the runtime keeps in RAM wherever the layers go
    /// ([`crate::gguf::GgufInfo::host_tensor_bytes`]).
    pub host_bytes: u64,
}

/// The size of the vision projector `model` launches with, 0 when it has none or it cannot be read.
fn projector_bytes(model: &LocalModel) -> u64 {
    model
        .mmproj
        .as_ref()
        .and_then(|path| std::fs::metadata(path).ok())
        .map_or(0, |meta| meta.len())
}

/// What earlier loads of a model showed its static estimate to be off by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Correction {
    /// Measured over planned memory, in thousandths.
    pub factor_permille: u32,
    /// The planned memory the factor was measured against; `None` for the footprint's own
    /// weights and overhead.
    pub base_bytes: Option<u64>,
    /// GPU memory kept free because a load ran out of it.
    pub reserve_bytes: u64,
}

impl Correction {
    pub const NONE: Correction = Correction {
        factor_permille: crate::calibration::NEUTRAL_PERMILLE,
        base_bytes: None,
        reserve_bytes: 0,
    };
}

impl Footprint {
    /// What `model` needs started with `launch`: the KV cache is one pool of `pool_tokens`,
    /// whatever the slots.
    pub fn of(model: &LocalModel, launch: &ModelLaunch) -> Self {
        if let Some(shape) = &model.info.cursus {
            // cursus-server casts the stored floats to the run dtype (bf16 on CUDA, f32 on the
            // CPU) and caches a full context; planned at f32 so either device fits. One slot
            // holds the whole pool. Never split by layer.
            let parameters = shape.unique_parameters().unwrap_or(u64::MAX / 4);
            return Footprint {
                host_bytes: 0,
                experts: Experts::default(),
                weights_bytes: model.size_bytes.max(parameters.saturating_mul(4)),
                kv_bytes: crate::cursus::cache_bytes(shape, u64::from(launch.pool_tokens), 4)
                    .unwrap_or(u64::MAX / 4),
                layers: None,
                max_gpu_layers: None,
                draft: DraftMemory::default(),
                overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            };
        }
        let kv_bytes = model
            .info
            .kv_bytes_per_token_kv(
                cache_element_bytes(&launch.cache_type_k),
                cache_element_bytes(&launch.cache_type_v),
            )
            .map_or(
                (model.size_bytes as f64 * UNKNOWN_KV_FRACTION) as u64,
                |per_token| per_token * u64::from(launch.pool_tokens),
            );
        let experts = Experts::of_info(&model.info, launch.cpu_moe_layers);
        // Every slot of a hybrid model reserves its recurrent state. It is counted where the
        // plan fills the GPU to the last expert layer; a dense model's pool is sized as it was,
        // within the margin the overhead leaves.
        let recurrent_bytes = if experts.layers > 0 {
            model
                .info
                .recurrent_bytes_per_slot()
                .saturating_mul(u64::from(launch.slots))
        } else {
            0
        };
        Footprint {
            weights_bytes: model.size_bytes,
            kv_bytes: kv_bytes.saturating_add(recurrent_bytes),
            layers: model
                .info
                .block_count
                .and_then(|layers| u32::try_from(layers).ok()),
            max_gpu_layers: launch.max_gpu_layers,
            draft: DraftMemory::default(),
            // The vision projector (`--mmproj`) loads beside the weights and is not in their size.
            overhead_bytes: runtime_overhead(
                u64::from(launch.pool_tokens),
                model.info.embedding_length,
                model.info.vocab_size,
            )
            .saturating_add(projector_bytes(model)),
            experts,
            host_bytes: model.info.host_tensor_bytes.min(model.size_bytes),
        }
    }

    /// The same footprint with a draft model's memory added.
    pub fn with_draft(self, draft: DraftMemory) -> Self {
        Footprint { draft, ..self }
    }

    /// An estimate from the weights' size alone, for a model not on disk yet: the KV cache as
    /// for a header without the model's shape, and an assumed layer count.
    pub fn estimate(weights_bytes: u64) -> Self {
        Footprint {
            host_bytes: 0,
            experts: Experts::default(),
            weights_bytes,
            kv_bytes: (weights_bytes as f64 * UNKNOWN_KV_FRACTION) as u64,
            layers: Some(ASSUMED_LAYERS),
            max_gpu_layers: None,
            draft: DraftMemory::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
        }
    }

    /// [`Footprint::corrected`] by `factor_permille` of all the model's fixed memory (weights plus
    /// overhead).
    pub fn calibrated(self, factor_permille: u32) -> Self {
        self.corrected(Correction {
            factor_permille,
            ..Correction::NONE
        })
    }

    /// The same footprint with its runtime overhead moved by what was measured: by the factor's
    /// share of the memory it was measured against (1000 is the static estimate), which leaves
    /// out what that measurement did not see, such as weights in RAM. The KV cache and the
    /// draft are left as computed, so the correction does not move with the pool the model is
    /// sized to. The factor is bounded by [`crate::calibration::clamp_factor`] and the overhead
    /// never falls below half the static one, so a model is not planned much tighter than the
    /// static estimate whatever was measured. The reserve comes on top.
    pub fn corrected(self, correction: Correction) -> Self {
        let factor = u128::from(crate::calibration::clamp_factor(correction.factor_permille));
        let base = correction.base_bytes.map_or_else(
            || u128::from(self.weights_bytes) + u128::from(self.overhead_bytes),
            u128::from,
        );
        let target = base * factor / 1000;
        let overhead = if target >= base {
            u128::from(self.overhead_bytes) + (target - base)
        } else {
            (u128::from(self.overhead_bytes) - (base - target).min(u128::from(self.overhead_bytes)))
                .max(u128::from(RUNTIME_OVERHEAD_BYTES / 2))
        };
        Footprint {
            overhead_bytes: u64::try_from(overhead)
                .unwrap_or(u64::MAX)
                .saturating_add(correction.reserve_bytes),
            ..self
        }
    }

    pub fn required_bytes(&self) -> u64 {
        self.weights_bytes + self.kv_bytes + self.overhead_bytes + self.draft.bytes
    }
}

/// MiB of host memory for llama.cpp's prompt cache (`--cache-ram`): what the setting asks for,
/// capped to the RAM left in `budget` after the model at `placement`.
pub fn prompt_cache_mb(requested_mb: u64, placement: &Placement, budget: Budget) -> u64 {
    let free_mb = budget.ram_bytes.saturating_sub(placement.ram_bytes) / (1024 * 1024);
    requested_mb.min(free_mb)
}

/// Bytes per KV cache element for llama.cpp's `--cache-type-k/v` values.
pub fn cache_element_bytes(cache_type: &str) -> f64 {
    match cache_type {
        "f32" => 4.0,
        "bf16" => 2.0,
        "q8_0" => 34.0 / 32.0,
        "q5_0" | "q5_1" => 22.0 / 32.0,
        "q4_0" | "q4_1" | "iq4_nl" => 18.0 / 32.0,
        _ => 2.0,
    }
}

/// Places a model on the GPU only (vLLM cannot offload to system memory).
pub fn place_on_gpu(footprint: Footprint, budget: Budget) -> Option<Placement> {
    let required = footprint.required_bytes();
    let room = if budget.unified {
        budget.ram_bytes
    } else {
        budget.vram_bytes
    };
    (required <= room).then_some(Placement {
        cpu_moe_layers: 0,
        gpu_layers: u32::MAX,
        all_layers_on_gpu: true,
        vram_bytes: if budget.unified { 0 } else { required },
        ram_bytes: if budget.unified { required } else { 0 },
        required_bytes: required,
    })
}

/// Places a model on the CPU lane (`placement = "cpu"`): no GPU layers, and its weights, KV
/// cache and runtime state all in system RAM, even when VRAM is free. `None` when the RAM left
/// in `budget` cannot hold it.
pub fn place_on_cpu(footprint: Footprint, budget: Budget) -> Option<Placement> {
    let required = footprint.required_bytes();
    (required <= budget.ram_bytes).then_some(Placement {
        cpu_moe_layers: 0,
        gpu_layers: 0,
        all_layers_on_gpu: false,
        vram_bytes: 0,
        ram_bytes: required,
        required_bytes: required,
    })
}

/// Places a model: entirely on the GPU if it fits, otherwise as many layers as fit with the rest
/// in system memory, otherwise `None`.
pub fn place(footprint: Footprint, budget: Budget) -> Option<Placement> {
    let required = footprint.required_bytes();
    if budget.unified || budget.vram_bytes == 0 {
        return (required <= budget.ram_bytes).then_some(Placement {
            cpu_moe_layers: 0,
            gpu_layers: if budget.unified { u32::MAX } else { 0 },
            all_layers_on_gpu: budget.unified,
            vram_bytes: 0,
            ram_bytes: required,
            required_bytes: required,
        });
    }
    let capped = match (footprint.max_gpu_layers, footprint.layers) {
        (Some(cap), Some(layers)) => cap < layers,
        _ => false,
    };
    // A draft kept in RAM leaves the GPU's share of the requirement and takes RAM instead, and
    // so do the weights the runtime never offloads and the experts of the layers `--n-cpu-moe`
    // names.
    let draft_in_ram = footprint.draft.ram_bytes.min(footprint.draft.bytes);
    let fixed_in_ram = draft_in_ram + footprint.host_bytes;
    let experts = footprint.experts;
    let whole_fits = |moe: u32| {
        let in_ram = fixed_in_ram + experts.bytes_in_first(moe);
        required - in_ram.min(required) <= budget.vram_bytes && in_ram <= budget.ram_bytes
    };
    let moe = match experts.in_ram {
        _ if experts.layers == 0 => 0,
        CpuMoeLayers::Off => 0,
        CpuMoeLayers::Layers(layers) => layers.min(experts.last()),
        // The fewest layers that let everything else fit the GPU; none when none does.
        CpuMoeLayers::Auto => (0..=experts.last())
            .find(|moe| whole_fits(*moe))
            .unwrap_or(0),
    };
    let experts_in_ram = experts.bytes_in_first(moe);
    let gpu_required = required - (fixed_in_ram + experts_in_ram).min(required);
    if whole_fits(moe) && !capped {
        return Some(Placement {
            gpu_layers: u32::MAX,
            all_layers_on_gpu: true,
            vram_bytes: gpu_required,
            ram_bytes: fixed_in_ram + experts_in_ram,
            required_bytes: required,
            cpu_moe_layers: moe,
        });
    }
    // Partial offload needs a layer count to split by.
    let layers = footprint.layers?.max(1);
    let split_weights = footprint
        .weights_bytes
        .saturating_sub(experts_in_ram + footprint.host_bytes);
    let per_layer = (split_weights + footprint.kv_bytes).div_ceil(u64::from(layers));
    // A draft on the GPU is not split: it comes off the room the main model's layers share.
    let draft_on_gpu = footprint.draft.bytes - draft_in_ram;
    let gpu_room = budget
        .vram_bytes
        .saturating_sub(footprint.overhead_bytes + draft_on_gpu);
    let gpu_layers = u32::try_from(gpu_room / per_layer.max(1))
        .unwrap_or(u32::MAX)
        .min(layers - 1)
        .min(footprint.max_gpu_layers.unwrap_or(u32::MAX));
    let vram = if gpu_layers == 0 {
        draft_on_gpu
    } else {
        u64::from(gpu_layers) * per_layer + footprint.overhead_bytes + draft_on_gpu
    };
    let ram = u64::from(layers - gpu_layers) * per_layer
        + if gpu_layers == 0 {
            footprint.overhead_bytes
        } else {
            0
        }
        + fixed_in_ram
        + experts_in_ram;
    (ram <= budget.ram_bytes && vram <= budget.vram_bytes).then_some(Placement {
        gpu_layers,
        all_layers_on_gpu: false,
        vram_bytes: vram,
        ram_bytes: ram,
        required_bytes: required,
        cpu_moe_layers: moe,
    })
}

/// The value llama-server ends up with: the last one the extra arguments give, else `field`.
fn effective<'a>(args: &'a [String], names: &[&str], field: &'a str) -> &'a str {
    let mut found = field;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.split_once('=') {
            Some((flag, value)) if names.contains(&flag) => found = value,
            None if names.contains(&arg.as_str()) => {
                found = args.next().map_or(found, String::as_str);
            }
            _ => {}
        }
    }
    found
}

fn flash_off(launch: &ModelLaunch) -> bool {
    effective(
        &launch.extra_args,
        &["-fa", "--flash-attn"],
        &launch.flash_attn,
    ) == "off"
}

/// `launch` with a tuned profile's settings, each only where the user set none, neither now nor
/// during the run that found them. Settings with no field of their own go to the end of the extra
/// arguments.
pub fn apply_profile(launch: &ModelLaunch, tuned: &TunedSettings, user: UserSet) -> ModelLaunch {
    let mut out = launch.clone();
    let held = user.or(tuned.held);
    if !held.cpu_moe_layers {
        out.cpu_moe_layers = CpuMoeLayers::from(tuned.cpu_moe_layers);
    }
    if !held.context && launch.context_auto && !launch.pool_fixed && tuned.context > 0 {
        out.context = launch.context.min(tuned.context);
        out.context_auto = false;
        out.pool_tokens = launch.pool_tokens.min(out.context);
        out.pool_max = launch.pool_max.min(out.context);
    }
    // A quantised cache of the search's was scored with flash attention on, so it keeps that.
    if !held.flash_attn || (!user.flash_attn && quantised(&tuned.cache_type)) {
        out.flash_attn = if tuned.flash_attn { "on" } else { "off" }.to_string();
    }
    // A quantised cache needs flash attention, which the user may have turned off.
    if !quantised(&tuned.cache_type) || !flash_off(&out) {
        if !held.cache_type_k {
            out.cache_type_k.clone_from(&tuned.cache_type);
        }
        if !held.cache_type_v {
            out.cache_type_v.clone_from(&tuned.cache_type);
        }
    } else if !user.flash_attn {
        out.flash_attn.clone_from(&launch.flash_attn);
    }
    // A quantised V cache the user kept must not meet a profile that turns flash attention off.
    let cache_v = effective(
        &out.extra_args,
        &["-ctv", "--cache-type-v"],
        &out.cache_type_v,
    );
    if !user.flash_attn && flash_off(&out) && quantised(cache_v) {
        out.flash_attn.clone_from(&launch.flash_attn);
    }
    let numbers = [
        ("--threads", tuned.threads, held.threads),
        ("--batch-size", tuned.batch_size, held.batch_size),
        ("--ubatch-size", tuned.ubatch_size, held.ubatch_size),
    ];
    for (flag, value, is_held) in numbers {
        if !is_held && value > 0 {
            out.extra_args.extend([flag.to_string(), value.to_string()]);
        }
    }
    if !held.mmap && !tuned.mmap {
        out.extra_args.push("--no-mmap".to_string());
    }
    if !held.draft && launch.draft.is_none() {
        out.draft = tuned.draft.clone().map(|model| DraftLaunch {
            model,
            max: None,
            min: None,
            gpu_layers: None,
        });
    }
    out
}

/// The planner's placement of `model` started with `launch` under `tuned`, with `draft` beside
/// it: the memory check of the tuning search ([`crate::tuning::tune`]).
pub fn tuned_placement(
    model: &LocalModel,
    launch: &ModelLaunch,
    tuned: &TunedSettings,
    draft: DraftMemory,
    budget: Budget,
) -> Option<Placement> {
    let mut wanted = apply_profile(launch, tuned, UserSet::default());
    wanted.pool_tokens = tuned.context;
    let mut footprint = Footprint::of(model, &wanted).with_draft(draft);
    footprint.overhead_bytes = footprint.overhead_bytes.saturating_add(ubatch_extra_bytes(
        u64::from(tuned.ubatch_size),
        model.info.vocab_size,
    ));
    place(footprint, budget)
}

/// What a load uses: `launch` with the model's tuned profile, when there is one and the planner
/// can still place it in `budget`; otherwise `launch` as it is.
pub fn tuned_launch(
    model: &LocalModel,
    launch: &ModelLaunch,
    tuned: Option<&TunedSettings>,
    user: UserSet,
    draft: DraftMemory,
    budget: Budget,
) -> ModelLaunch {
    let Some(tuned) = tuned else {
        return launch.clone();
    };
    let wanted = apply_profile(launch, tuned, user);
    let mut footprint = Footprint::of(model, &wanted).with_draft(draft);
    let ubatch = if user.or(tuned.held).ubatch_size {
        0
    } else {
        u64::from(tuned.ubatch_size)
    };
    footprint.overhead_bytes = footprint
        .overhead_bytes
        .saturating_add(ubatch_extra_bytes(ubatch, model.info.vocab_size));
    match place(footprint, budget) {
        Some(_) => wanted,
        None => launch.clone(),
    }
}

/// Whether a model fits in memory now, for agents choosing a model (`list_models`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Loaded already.
    Loaded,
    /// Fits beside the loaded models.
    Fits,
    /// Fits once loaded models nobody is using are unloaded (a swap).
    AfterUnloadingIdle,
    /// Does not fit while the models in use stay loaded, or not at all on this machine.
    DoesNotFit,
}

impl Fit {
    pub fn as_str(self) -> &'static str {
        match self {
            Fit::Loaded => "loaded",
            Fit::Fits => "fits_now",
            Fit::AfterUnloadingIdle => "fits_after_unloading_idle",
            Fit::DoesNotFit => "does_not_fit",
        }
    }
}

/// Memory a loaded model holds, and whether it is idle: no call on it or waiting for it, and
/// no agent mid-turn on it, so it may be unloaded for another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub vram_bytes: u64,
    pub ram_bytes: u64,
    pub idle: bool,
}

/// Whether a model that is not loaded fits beside the loaded models in `held` (the other
/// models), or once the idle ones are unloaded, with `place` the model's placer. Returns the
/// placement it would get, when it fits. Nothing is loaded or unloaded.
pub fn fit_beside(
    held: &[Held],
    budget: Budget,
    place: impl Fn(Budget) -> Option<Placement>,
) -> (Fit, Option<Placement>) {
    let left = |models: &mut dyn Iterator<Item = &Held>| {
        let (vram, ram) = models.fold((0, 0), |(vram, ram), held| {
            (vram + held.vram_bytes, ram + held.ram_bytes)
        });
        Budget {
            vram_bytes: budget.vram_bytes.saturating_sub(vram),
            ram_bytes: budget.ram_bytes.saturating_sub(ram),
            unified: budget.unified,
        }
    };
    if let Some(placement) = place(left(&mut held.iter())) {
        return (Fit::Fits, Some(placement));
    }
    if held.iter().any(|held| held.idle)
        && let Some(placement) = place(left(&mut held.iter().filter(|held| !held.idle)))
    {
        return (Fit::AfterUnloadingIdle, Some(placement));
    }
    (Fit::DoesNotFit, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn fit_beside_counts_what_is_loaded_and_what_could_be_unloaded() {
        let budget = Budget {
            vram_bytes: 8 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        // Needs 5 GiB of VRAM and nothing else.
        let place = |left: Budget| {
            (left.vram_bytes >= 5 * GIB).then_some(Placement {
                cpu_moe_layers: 0,
                gpu_layers: u32::MAX,
                all_layers_on_gpu: true,
                vram_bytes: 5 * GIB,
                ram_bytes: 0,
                required_bytes: 5 * GIB,
            })
        };
        let held = |gib: u64, idle: bool| Held {
            vram_bytes: gib * GIB,
            ram_bytes: 0,
            idle,
        };
        assert_eq!(fit_beside(&[], budget, place).0, Fit::Fits);
        assert_eq!(fit_beside(&[held(2, false)], budget, place).0, Fit::Fits);
        // 4 GiB held: fits only once the idle model goes.
        let (fit, placement) = fit_beside(&[held(4, true)], budget, place);
        assert_eq!(fit, Fit::AfterUnloadingIdle);
        assert!(placement.is_some_and(|p| p.all_layers_on_gpu));
        assert_eq!(
            fit_beside(&[held(2, true), held(2, false)], budget, place).0,
            Fit::AfterUnloadingIdle
        );
        // A model in use is never counted as free.
        assert_eq!(
            fit_beside(&[held(4, false)], budget, place),
            (Fit::DoesNotFit, None)
        );
        assert_eq!(
            fit_beside(&[held(2, true), held(4, false)], budget, place).0,
            Fit::DoesNotFit
        );
        // Too large for the machine at all.
        let never = |_: Budget| None;
        assert_eq!(fit_beside(&[], budget, never).0, Fit::DoesNotFit);
        assert_eq!(
            Fit::AfterUnloadingIdle.as_str(),
            "fits_after_unloading_idle"
        );
    }

    /// A 32-layer model with 4 GiB of weights and 1 GiB of KV cache.
    fn footprint() -> Footprint {
        Footprint {
            host_bytes: 0,
            experts: crate::planner::Experts::default(),
            weights_bytes: 4 * GIB,
            kv_bytes: GIB,
            layers: Some(32),
            max_gpu_layers: None,
            draft: DraftMemory::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
        }
    }

    #[test]
    fn the_runtime_overhead_grows_with_the_context_and_never_falls_below_the_flat_figure() {
        // Without the embedding width or the vocabulary: the flat figure.
        assert_eq!(
            runtime_overhead(131_072, None, Some(1)),
            RUNTIME_OVERHEAD_BYTES
        );
        assert_eq!(
            runtime_overhead(131_072, Some(4096), None),
            RUNTIME_OVERHEAD_BYTES
        );
        // A small context of a small model: the flat figure is the floor.
        assert_eq!(
            runtime_overhead(1024, Some(1024), Some(32_000)),
            RUNTIME_OVERHEAD_BYTES
        );
        // An 8B model (4096 wide, 128K vocabulary): 256 MiB, 250 MiB of logits, and 8 bytes per
        // token per width unit of context.
        let at = |context| runtime_overhead(context, Some(4096), Some(128_256));
        assert_eq!(
            at(32_768),
            BASE_OVERHEAD_BYTES + 512 * 128_256 * 4 + 32_768 * 4096 * 8
        );
        assert!(
            at(131_072) > 4 * at(32_768) / 2,
            "it grows with the context"
        );
        // And a model's footprint takes it at its pool.
        let mut model = crate::scan::LocalModel {
            id: "m".into(),
            path: "m.gguf".into(),
            parts: 1,
            size_bytes: 4 * GIB,
            info: crate::gguf::GgufInfo {
                block_count: Some(32),
                embedding_length: Some(4096),
                head_count: Some(32),
                head_count_kv: Some(8),
                vocab_size: Some(128_256),
                ..crate::gguf::GgufInfo::default()
            },
            mmproj: None,
            repo: None,
            format: crate::scan::Format::Gguf,
        };
        let launch = |pool_tokens| launch(1, pool_tokens, "f16", "f16");
        assert_eq!(
            Footprint::of(&model, &launch(32_768)).overhead_bytes,
            at(32_768)
        );
        model.info.vocab_size = None;
        assert_eq!(
            Footprint::of(&model, &launch(32_768)).overhead_bytes,
            RUNTIME_OVERHEAD_BYTES
        );
    }

    #[test]
    fn a_vision_projector_adds_its_size_to_the_footprint() {
        let dir = tempfile::tempdir().unwrap();
        let projector = dir.path().join("mmproj-m-BF16.gguf");
        std::fs::File::create(&projector)
            .unwrap()
            .set_len(900 << 20)
            .unwrap();
        let mut model = crate::scan::LocalModel {
            id: "m".into(),
            path: "m.gguf".into(),
            parts: 1,
            size_bytes: 4 * GIB,
            info: crate::gguf::GgufInfo {
                block_count: Some(32),
                embedding_length: Some(4096),
                head_count: Some(32),
                head_count_kv: Some(8),
                ..crate::gguf::GgufInfo::default()
            },
            mmproj: None,
            repo: None,
            format: crate::scan::Format::Gguf,
        };
        let launch = launch(1, 8192, "f16", "f16");
        let plain = Footprint::of(&model, &launch);
        model.mmproj = Some(projector);
        let seeing = Footprint::of(&model, &launch);
        assert_eq!(seeing.overhead_bytes, plain.overhead_bytes + (900 << 20));
        assert_eq!(seeing.weights_bytes, plain.weights_bytes);
        // One that is gone adds nothing.
        model.mmproj = Some(dir.path().join("gone.gguf"));
        assert_eq!(Footprint::of(&model, &launch), plain);
    }

    #[test]
    fn the_overhead_terms_reproduce_the_runtime_overhead() {
        let (embedding, vocab) = (Some(2048), Some(151_936));
        let (base, per_token) = overhead_terms(embedding, vocab).unwrap();
        for context in [4096, 65_536] {
            assert_eq!(
                (base + per_token * context).max(RUNTIME_OVERHEAD_BYTES),
                runtime_overhead(context, embedding, vocab),
                "{context}"
            );
        }
        assert_eq!(overhead_terms(Some(2048), None), None);
    }

    #[test]
    fn experts_kept_in_ram_free_the_gpu_for_the_rest() {
        // 4 GiB of weights, 3 GiB of them experts over 32 layers (96 MiB a layer); a 4 GiB GPU
        // cannot take 5.5 GiB whole.
        let moe = |in_ram| Footprint {
            experts: Experts {
                per_layer_bytes: 3 * GIB / 32,
                first_layer: 0,
                layers: 32,
                in_ram,
            },
            ..footprint()
        };
        let budget = Budget {
            vram_bytes: 4 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let off = place(moe(CpuMoeLayers::Off), budget).unwrap();
        assert!(!off.all_layers_on_gpu);
        assert_eq!(off.cpu_moe_layers, 0);
        // Auto: the fewest layers whose experts leave 4 GiB for the rest. 5.5 GiB needs 1.5 GiB
        // off the GPU: 16 layers of 96 MiB.
        let auto = place(moe(CpuMoeLayers::Auto), budget).unwrap();
        assert!(auto.all_layers_on_gpu);
        assert_eq!(auto.cpu_moe_layers, 16);
        assert_eq!(auto.ram_bytes, 16 * (3 * GIB / 32));
        assert_eq!(auto.vram_bytes + auto.ram_bytes, auto.required_bytes);
        // A number is taken as given, and capped to the layers there are.
        let all = place(moe(CpuMoeLayers::Layers(99)), budget).unwrap();
        assert_eq!(all.cpu_moe_layers, 32);
        assert_eq!(all.ram_bytes, 3 * GIB);
        // Too little RAM for the experts (or for layers): nothing fits.
        let tight = Budget {
            ram_bytes: GIB,
            ..budget
        };
        assert_eq!(place(moe(CpuMoeLayers::Auto), tight), None);
        // A dense model ignores the setting.
        let dense = Footprint {
            experts: Experts {
                in_ram: CpuMoeLayers::Auto,
                ..Experts::default()
            },
            ..footprint()
        };
        assert_eq!(place(dense, budget).unwrap().cpu_moe_layers, 0);
        // Experts counted from the first layer: dense leading layers hold none.
        let leading = Experts {
            per_layer_bytes: 10,
            first_layer: 3,
            layers: 5,
            in_ram: CpuMoeLayers::Off,
        };
        assert_eq!(leading.bytes_in_first(2), 0);
        assert_eq!(leading.bytes_in_first(5), 20);
        assert_eq!(leading.bytes_in_first(100), 50);
        assert_eq!(leading.last(), 8);
    }

    #[test]
    fn weights_the_runtime_keeps_in_ram_take_no_room_on_the_gpu() {
        // 12 GiB of weights, 8 GiB of them an input table: 4 GiB, the cache and the overhead
        // fit a 6 GiB GPU whole.
        let split = |vram_gib| {
            place(
                Footprint {
                    weights_bytes: 12 * GIB,
                    host_bytes: 8 * GIB,
                    ..footprint()
                },
                Budget {
                    vram_bytes: vram_gib * GIB,
                    ram_bytes: 16 * GIB,
                    unified: false,
                },
            )
            .unwrap()
        };
        let whole = split(6);
        assert!(whole.all_layers_on_gpu, "{whole:?}");
        assert_eq!(whole.ram_bytes, 8 * GIB);
        assert_eq!(whole.vram_bytes + whole.ram_bytes, whole.required_bytes);
        // Split by layer, the table is no part of a layer.
        let partial = split(3);
        assert!(!partial.all_layers_on_gpu && partial.gpu_layers > 0);
        assert!(partial.ram_bytes > 8 * GIB, "{partial:?}");
        // The CPU lane holds everything in RAM either way.
        let cpu = Budget {
            vram_bytes: 0,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let table = Footprint {
            host_bytes: 2 * GIB,
            ..footprint()
        };
        assert_eq!(place(table, cpu), place(footprint(), cpu));
    }

    #[test]
    fn calibration_moves_only_the_overhead_and_within_bounds() {
        let base = footprint();
        assert_eq!(base.calibrated(1000), base);
        // 10% over on 4 GiB of weights and 512 MiB of overhead.
        let over = base.calibrated(1100);
        assert_eq!(over.weights_bytes, base.weights_bytes);
        assert_eq!(over.kv_bytes, base.kv_bytes);
        assert_eq!(
            over.overhead_bytes,
            RUNTIME_OVERHEAD_BYTES + (4 * GIB + RUNTIME_OVERHEAD_BYTES) / 10
        );
        // Wild factors are held to the bounds.
        let capped = base.calibrated(100_000);
        assert_eq!(capped.overhead_bytes, base.calibrated(1500).overhead_bytes);
        let floored = base.calibrated(1);
        assert_eq!(floored.overhead_bytes, base.calibrated(950).overhead_bytes);
        // Planning never goes much below the static estimate: the overhead keeps half at least.
        assert!(floored.overhead_bytes >= RUNTIME_OVERHEAD_BYTES / 2);
        assert!(floored.required_bytes() * 100 >= base.required_bytes() * 93);
    }

    #[test]
    fn a_calibrated_footprint_reserves_more_room() {
        let budget = Budget {
            vram_bytes: 5 * GIB + RUNTIME_OVERHEAD_BYTES + 100 * 1024 * 1024,
            ram_bytes: 32 * GIB,
            unified: false,
        };
        let plain = place(footprint(), budget).expect("fits");
        assert!(plain.all_layers_on_gpu);
        // Measured 30% over: the same model no longer fits entirely on this GPU.
        let tight = place(footprint().calibrated(1300), budget).expect("fits partly");
        assert!(!tight.all_layers_on_gpu);
    }

    #[test]
    fn whole_models_go_to_the_gpu_when_they_fit() {
        let budget = Budget {
            vram_bytes: 8 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let placement = place(footprint(), budget).unwrap();
        assert!(placement.all_layers_on_gpu);
        assert_eq!(placement.vram_bytes, 5 * GIB + RUNTIME_OVERHEAD_BYTES);
        assert_eq!(placement.ram_bytes, 0);
    }

    #[test]
    fn models_split_across_gpu_and_ram_when_vram_is_short() {
        let budget = Budget {
            vram_bytes: 3 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let placement = place(footprint(), budget).unwrap();
        // 5 GiB over 32 layers = 160 MiB a layer; 2.5 GiB of room holds 16 layers.
        assert_eq!(placement.gpu_layers, 16);
        assert!(placement.vram_bytes <= 3 * GIB);
        assert_eq!(placement.ram_bytes, 16 * 160 * 1024 * 1024);
    }

    #[test]
    fn nothing_is_placed_without_room() {
        let tight = Budget {
            vram_bytes: 2 * GIB,
            ram_bytes: GIB,
            unified: false,
        };
        assert_eq!(place(footprint(), tight), None);
        let cpu_only = Budget {
            vram_bytes: 0,
            ram_bytes: 6 * GIB,
            unified: false,
        };
        assert_eq!(place(footprint(), cpu_only).unwrap().gpu_layers, 0);
        let unified = Budget {
            unified: true,
            ..cpu_only
        };
        assert!(place(footprint(), unified).unwrap().all_layers_on_gpu);
    }

    #[test]
    fn cpu_lane_placement_takes_only_ram_even_when_vram_is_free() {
        let budget = Budget {
            vram_bytes: 24 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let placement = place_on_cpu(footprint(), budget).unwrap();
        assert_eq!(placement.gpu_layers, 0);
        assert!(!placement.all_layers_on_gpu);
        assert_eq!(placement.vram_bytes, 0);
        assert_eq!(placement.ram_bytes, 5 * GIB + RUNTIME_OVERHEAD_BYTES);
        // The ordinary planner would have put the same model on the GPU.
        assert!(place(footprint(), budget).unwrap().all_layers_on_gpu);
        // It does not spill to VRAM: with the RAM short it is not placed at all.
        let short = Budget {
            ram_bytes: 5 * GIB,
            ..budget
        };
        assert_eq!(place_on_cpu(footprint(), short), None);
        // Unified memory is one pool of RAM, and the model is still served on the CPU.
        let unified = Budget {
            unified: true,
            ..budget
        };
        assert_eq!(place_on_cpu(footprint(), unified).unwrap().gpu_layers, 0);
    }

    #[test]
    fn gpu_only_placement_never_spills_to_ram() {
        let short = Budget {
            vram_bytes: 3 * GIB,
            ram_bytes: 64 * GIB,
            unified: false,
        };
        assert_eq!(place_on_gpu(footprint(), short), None);
        let roomy = Budget {
            vram_bytes: 8 * GIB,
            ..short
        };
        assert!(place_on_gpu(footprint(), roomy).unwrap().all_layers_on_gpu);
    }

    #[test]
    fn estimates_from_file_size_can_still_split() {
        let estimate = Footprint::estimate(10 * GIB);
        assert_eq!(estimate.kv_bytes, 2 * GIB);
        let budget = Budget {
            vram_bytes: 6 * GIB,
            ram_bytes: 32 * GIB,
            unified: false,
        };
        let placement = place(estimate, budget).unwrap();
        assert!(placement.gpu_layers > 0 && !placement.all_layers_on_gpu);
    }

    #[test]
    fn the_prompt_cache_takes_what_the_setting_asks_within_the_ram_left() {
        let budget = Budget {
            vram_bytes: 8 * GIB,
            ram_bytes: 10 * GIB,
            unified: false,
        };
        let on_gpu = place(footprint(), budget).unwrap();
        assert_eq!(prompt_cache_mb(8192, &on_gpu, budget), 8192);
        assert_eq!(prompt_cache_mb(0, &on_gpu, budget), 0);
        // A model that spills into RAM leaves less: 10 GiB less 4 GiB of the model.
        let split = Placement {
            ram_bytes: 4 * GIB,
            ..on_gpu
        };
        assert_eq!(prompt_cache_mb(8192, &split, budget), 6144);
        let full = Placement {
            ram_bytes: 12 * GIB,
            ..on_gpu
        };
        assert_eq!(prompt_cache_mb(8192, &full, budget), 0);
    }

    fn kv_model() -> LocalModel {
        LocalModel {
            id: "m".into(),
            path: std::path::PathBuf::from("m.gguf"),
            parts: 1,
            size_bytes: 4 * GIB,
            info: crate::gguf::GgufInfo {
                block_count: Some(32),
                embedding_length: Some(4096),
                head_count: Some(32),
                head_count_kv: Some(8),
                ..crate::gguf::GgufInfo::default()
            },
            mmproj: None,
            repo: None,
            format: crate::scan::Format::Gguf,
        }
    }

    fn launch(slots: u32, pool_tokens: u32, k: &str, v: &str) -> ModelLaunch {
        ModelLaunch {
            cpu_moe_layers: Default::default(),
            moe_context_policy: Default::default(),
            context: 4096,
            context_auto: false,
            pool_tokens,
            pool_fixed: true,
            pool_start_auto: false,
            pool_clamped: false,
            pool_max: pool_tokens,
            slots,
            cache_type_k: k.into(),
            cache_type_v: v.into(),
            flash_attn: "auto".into(),
            max_gpu_layers: None,
            max_wait_s: 600,
            max_output_tokens: 8192,
            extra_args: Vec::new(),
            draft: None,
        }
    }

    #[test]
    fn a_cursus_model_is_one_piece_with_the_footprint_of_its_loop_config() {
        let shape = crate::cursus::CursusShape {
            vocab: 32000,
            width: 512,
            heads: 8,
            kv_heads: 2,
            head_dim: 64,
            ff: 1408,
            middle_passes: 4,
            untied: false,
            window: None,
        };
        let parameters = shape.unique_parameters().unwrap();
        let mut model = kv_model();
        model.size_bytes = parameters * 2;
        model.format = crate::scan::Format::CursusSafetensors;
        model.info.cursus = Some(shape.clone());
        let planned = Footprint::of(&model, &launch(1, 32768, "f16", "f16"));
        assert_eq!(planned.weights_bytes, parameters * 4);
        assert_eq!(planned.layers, None);
        assert_eq!(
            planned.kv_bytes,
            crate::cursus::cache_bytes(&shape, 32768, 4).unwrap()
        );
        // The one slot has the whole pool, whatever the number of slots asked for.
        let four = Footprint::of(&model, &launch(4, 32768, "f16", "f16"));
        assert_eq!(four.kv_bytes, planned.kv_bytes);
    }

    #[test]
    fn the_kv_cache_is_one_pool_whatever_the_slots() {
        let model = kv_model();
        let kv = |slots, pool, k, v| Footprint::of(&model, &launch(slots, pool, k, v)).kv_bytes;
        // 32 layers x 8 KV heads x (128 + 128) x 2 bytes = 128 KiB a token.
        assert_eq!(kv(1, 16384, "f16", "f16"), 16384 * 131_072);
        assert_eq!(kv(1, 16384, "f16", "f16"), kv(16, 16384, "f16", "f16"));
        assert_eq!(kv(4, 32768, "f16", "f16"), 2 * kv(4, 16384, "f16", "f16"));
        // K at q8_0 with V at f16 lies between the two uniform types.
        let mixed = kv(4, 16384, "q8_0", "f16");
        assert!(kv(4, 16384, "q8_0", "q8_0") < mixed && mixed < kv(4, 16384, "f16", "f16"));
    }

    #[test]
    fn a_gpu_layer_cap_leaves_the_rest_in_ram() {
        let budget = Budget {
            vram_bytes: 24 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let capped = Footprint {
            max_gpu_layers: Some(8),
            ..footprint()
        };
        let placement = place(capped, budget).unwrap();
        assert_eq!(placement.gpu_layers, 8);
        assert!(!placement.all_layers_on_gpu);
        // 5 GiB over 32 layers = 160 MiB a layer; the 24 layers left stay in RAM.
        assert_eq!(placement.ram_bytes, 24 * 160 * 1024 * 1024);
    }

    #[test]
    fn a_draft_model_counts_in_the_memory_a_model_needs() {
        let draft = DraftMemory {
            bytes: GIB,
            ram_bytes: 0,
        };
        let with = footprint().with_draft(draft);
        assert_eq!(with.required_bytes(), footprint().required_bytes() + GIB);
        // On the GPU it takes VRAM beside the model.
        let roomy = Budget {
            vram_bytes: 8 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let placement = place(with, roomy).unwrap();
        assert!(placement.all_layers_on_gpu);
        assert_eq!(placement.vram_bytes, 6 * GIB + RUNTIME_OVERHEAD_BYTES);
        // Kept in RAM it takes RAM and leaves the VRAM the model alone needs.
        let in_ram = place(
            footprint().with_draft(DraftMemory {
                ram_bytes: GIB,
                ..draft
            }),
            roomy,
        )
        .unwrap();
        assert_eq!(in_ram.vram_bytes, 5 * GIB + RUNTIME_OVERHEAD_BYTES);
        assert_eq!(in_ram.ram_bytes, GIB);
        // A model that fits alone on this GPU no longer does with the draft beside it: its
        // layers are pushed to RAM instead.
        let tight = Budget {
            vram_bytes: 5 * GIB + RUNTIME_OVERHEAD_BYTES,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        assert!(place(footprint(), tight).unwrap().all_layers_on_gpu);
        let pushed = place(with, tight).unwrap();
        assert!(!pushed.all_layers_on_gpu);
        assert!(pushed.vram_bytes <= tight.vram_bytes);
        // Nothing is placed when not even RAM holds the draft too.
        let short = Budget {
            vram_bytes: 0,
            ram_bytes: 6 * GIB + RUNTIME_OVERHEAD_BYTES - 1,
            unified: false,
        };
        assert_eq!(place(with, short), None);
        assert!(place(footprint(), short).is_some());
    }

    #[test]
    fn a_draft_larger_than_the_vram_left_is_not_placed_on_it() {
        // 2 GiB of VRAM cannot hold a 3 GiB draft, whatever the model's layers do.
        let budget = Budget {
            vram_bytes: 2 * GIB,
            ram_bytes: 64 * GIB,
            unified: false,
        };
        let big_draft = DraftMemory {
            bytes: 3 * GIB,
            ram_bytes: 0,
        };
        assert_eq!(place(footprint().with_draft(big_draft), budget), None);
        // The same draft held in RAM is fine, and the model's layers use the VRAM.
        let in_ram = DraftMemory {
            ram_bytes: 3 * GIB,
            ..big_draft
        };
        let placement = place(footprint().with_draft(in_ram), budget).unwrap();
        assert!(placement.vram_bytes <= budget.vram_bytes);
        assert!(placement.ram_bytes >= 3 * GIB);
    }

    #[test]
    fn a_draft_split_between_gpu_and_ram_takes_both() {
        let budget = Budget {
            vram_bytes: 24 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        };
        let split = DraftMemory {
            bytes: 2 * GIB,
            ram_bytes: GIB,
        };
        let placement = place(footprint().with_draft(split), budget).unwrap();
        assert!(placement.all_layers_on_gpu);
        assert_eq!(placement.vram_bytes, 5 * GIB + RUNTIME_OVERHEAD_BYTES + GIB);
        assert_eq!(placement.ram_bytes, GIB);
    }

    #[test]
    fn cache_types_scale_the_kv_cache() {
        assert_eq!(cache_element_bytes("f16"), 2.0);
        assert!(cache_element_bytes("q8_0") < 1.1);
    }

    fn tuned() -> TunedSettings {
        TunedSettings {
            cpu_moe_layers: 4,
            threads: 8,
            batch_size: 1024,
            ubatch_size: 256,
            flash_attn: true,
            cache_type: "q8_0".into(),
            context: 8_192,
            mmap: false,
            draft: Some("small".into()),
            held: UserSet::default(),
        }
    }

    fn auto_launch() -> ModelLaunch {
        ModelLaunch {
            context_auto: true,
            context: 65_536,
            pool_fixed: false,
            ..launch(2, 16_384, "f16", "f16")
        }
    }

    #[test]
    fn a_profile_is_used_where_the_user_set_nothing() {
        let out = apply_profile(&auto_launch(), &tuned(), UserSet::default());
        assert_eq!(out.cpu_moe_layers, CpuMoeLayers::Layers(4));
        assert_eq!((out.context, out.pool_tokens), (8_192, 8_192));
        assert_eq!(
            (out.cache_type_k.as_str(), out.flash_attn.as_str()),
            ("q8_0", "on")
        );
        assert_eq!(out.draft.map(|d| d.model), Some("small".to_string()));
        assert_eq!(
            out.extra_args,
            [
                "--threads",
                "8",
                "--batch-size",
                "1024",
                "--ubatch-size",
                "256",
                "--no-mmap"
            ]
        );
    }

    #[test]
    fn a_profile_applies_nothing_the_user_held_during_its_run() {
        let everything = UserSet {
            cpu_moe_layers: true,
            threads: true,
            batch_size: true,
            ubatch_size: true,
            flash_attn: true,
            cache_type_k: true,
            cache_type_v: true,
            context: true,
            mmap: true,
            draft: true,
        };
        // The user has removed every setting since the run, and its cache was theirs.
        let profile = TunedSettings {
            cache_type: "f16".into(),
            held: everything,
            ..tuned()
        };
        let launch = auto_launch();
        assert_eq!(apply_profile(&launch, &profile, UserSet::default()), launch);
    }

    #[test]
    fn a_scored_quantised_cache_keeps_flash_attention_after_a_held_value_is_removed() {
        let profile = TunedSettings {
            held: UserSet {
                flash_attn: true,
                ..UserSet::default()
            },
            ..tuned()
        };
        let out = apply_profile(&auto_launch(), &profile, UserSet::default());
        assert_eq!(out.flash_attn, "on");
        assert_eq!(out.cache_type_v, "q8_0");
    }

    #[test]
    fn a_profile_never_overrides_what_the_user_set() {
        let user = UserSet {
            cpu_moe_layers: true,
            threads: true,
            batch_size: true,
            ubatch_size: true,
            flash_attn: true,
            cache_type_k: true,
            cache_type_v: true,
            context: true,
            mmap: true,
            draft: true,
        };
        let launch = auto_launch();
        assert_eq!(apply_profile(&launch, &tuned(), user), launch);
    }

    #[test]
    fn a_profile_keeps_flash_attention_for_a_quantised_cache_the_user_set() {
        let profile = TunedSettings {
            flash_attn: false,
            cache_type: "f16".into(),
            ..tuned()
        };
        let cache_set = UserSet {
            cache_type_v: true,
            ..UserSet::default()
        };
        let by_key = ModelLaunch {
            cache_type_v: "q8_0".into(),
            ..auto_launch()
        };
        let mut by_flag = auto_launch();
        by_flag.extra_args = vec!["-ctv".into(), "q8_0".into()];
        let mut by_inline_flag = auto_launch();
        by_inline_flag.extra_args = vec!["--cache-type-v=q8_0".into()];
        for launch in [by_key, by_flag, by_inline_flag] {
            let out = apply_profile(&launch, &profile, cache_set);
            assert_eq!(out.flash_attn, launch.flash_attn, "{launch:?}");
        }
        // With no quantised cache of the user's, the profile turns it off.
        let out = apply_profile(&auto_launch(), &profile, UserSet::default());
        assert_eq!(out.flash_attn, "off");
    }

    #[test]
    fn a_profile_adds_no_quantised_cache_when_the_arguments_turn_flash_attention_off() {
        let mut launch = auto_launch();
        launch.extra_args = vec!["--flash-attn".into(), "off".into()];
        let user = UserSet {
            flash_attn: true,
            ..UserSet::default()
        };
        let out = apply_profile(&launch, &tuned(), user);
        assert_eq!(out.cache_type_v, launch.cache_type_v);
    }

    #[test]
    fn a_profile_that_no_longer_fits_is_not_used() {
        let model = kv_model();
        let launch = auto_launch();
        let none = Budget::default();
        let out = tuned_launch(
            &model,
            &launch,
            Some(&tuned()),
            UserSet::default(),
            DraftMemory::default(),
            none,
        );
        assert_eq!(out, launch);
        let ample = Budget {
            vram_bytes: 64 * GIB,
            ram_bytes: 64 * GIB,
            unified: false,
        };
        let out = tuned_launch(
            &model,
            &launch,
            Some(&tuned()),
            UserSet::default(),
            DraftMemory::default(),
            ample,
        );
        assert_eq!(out.context, 8_192);
    }
}
