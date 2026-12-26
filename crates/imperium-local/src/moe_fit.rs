//! How large a KV pool a mixture-of-experts model may have: the speed-versus-context trade.
//!
//! A MoE model keeps every layer on the GPU even when its experts do not fit: `--n-cpu-moe N`
//! leaves the experts of the first `N` layers in RAM, where the CPU runs them. Every token pays
//! for each expert layer left in RAM, so the number of such layers sets decode speed, and the
//! KV pool takes the VRAM those experts would use. Sizing the pool first and placing experts in
//! what is left (the plain rule for a dense model, whose layers all stay on the GPU) therefore
//! trades speed for context without saying so: a large ceiling pushes experts to the CPU and
//! the GPU idles while the CPU works.
//!
//! [`MoeContextPolicy::Speed`] (an owner setting; `context` is the default) prices that trade: the experts are placed first,
//! at [`MOE_MIN_CONTEXT`] tokens, and the pool
//! may grow only while no further expert layer moves to RAM. The ceiling is smaller than
//! the memory would allow with experts spilled; [`MoeContextPolicy::Context`] keeps that larger
//! ceiling (the rule before this module) for an owner who wants context over speed.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crate::context::largest_fitting;
use crate::planner::Placement;
use imperium_config::ModelLaunch;
pub use imperium_config::MoeContextPolicy;

/// The context a MoE model's experts are placed for under [`MoeContextPolicy::Speed`]: enough
/// for several agents sharing the pool to work in (the pool is one, shared by every slot), well
/// above the bare minimum ([`crate::context::MIN_WORKING_CONTEXT`]) that dense models are cut
/// to; the model's own context caps it. A model that cannot hold the experts it wants beside
/// this much KV spills them to RAM, as before: the floor wins over expert residency, and speed
/// wins above the floor.
pub const MOE_MIN_CONTEXT: u32 = 65_536;

/// What the pool may not take GPU memory from while it is sized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keep {
    /// The expert layers of a MoE model ([`keeps_experts`]).
    pub experts: bool,
    /// The layers a model split between the GPU and RAM has on the GPU ([`keeps_layers`]).
    pub layers: bool,
}

/// The largest pool in `lo..=hi` that `place` accepts, keeping every layer on the GPU when the
/// model is wholly on it at `lo`.
///
/// With [`Keep::experts`] (a MoE model under [`MoeContextPolicy::Speed`]) the pool must also leave
/// no more expert layers in RAM than the split of the largest pool up to [`MOE_MIN_CONTEXT`]
/// tokens (or `hi`) that the placement holds whole: the split the pool starts from, which later
/// growth may not worsen. When even `lo` is not whole (or nothing fits) the constraint is a
/// no-op, so the ceiling is never below what [`MoeContextPolicy::Context`] gives up to the
/// floor. With [`Keep::layers`] the pool of a model that is not whole even at `lo` likewise takes
/// no layer the GPU holds at that floor ([`layers_kept`]). `place` is the planner's placement of
/// the model for a pool of that many tokens.
pub fn fit_pool(lo: u32, hi: u32, keep: Keep, place: impl Fn(u32) -> Option<Placement>) -> u32 {
    let Some(base) = place(lo) else {
        return lo;
    };
    let whole = base.all_layers_on_gpu;
    let fits = |tokens: u32| place(tokens).is_some_and(|p| !whole || p.all_layers_on_gpu);
    let experts_ram = if keep.experts {
        let floor = largest_fitting(lo, MOE_MIN_CONTEXT.min(hi).max(lo), fits);
        place(floor).map_or(u32::MAX, |p| p.cpu_moe_layers)
    } else {
        u32::MAX
    };
    let layers = if keep.layers && !whole {
        layers_kept(lo, hi, &place)
    } else {
        0
    };
    largest_fitting(lo, hi, |tokens| {
        fits(tokens)
            && place(tokens)
                .is_some_and(|p| p.cpu_moe_layers <= experts_ram && p.gpu_layers >= layers)
    })
}

/// The layers a model split between the GPU and RAM has on the GPU with a pool of up to
/// [`MOE_MIN_CONTEXT`] tokens within `lo..=hi`: a larger pool may not take them.
pub fn layers_kept(lo: u32, hi: u32, place: impl Fn(u32) -> Option<Placement>) -> u32 {
    let floor = largest_fitting(lo, MOE_MIN_CONTEXT.min(hi).max(lo), |t| place(t).is_some());
    place(floor).map_or(0, |p| p.gpu_layers)
}

/// Whether the experts of a model with `expert_layers` layers of them are kept first when
/// sizing the pool for `launch`. Only the `speed` policy keeps them, and never against an
/// owner's explicit `context` or fixed `pool_tokens`, which always win.
pub fn keeps_experts(launch: &ModelLaunch, expert_layers: u32) -> bool {
    launch.moe_context_policy == MoeContextPolicy::Speed
        && expert_layers > 0
        && keeps_layers(launch)
}

/// Whether the pool of `launch` gives way to the layers of a model that is split between the GPU
/// and RAM: unless the owner set the `context` or the `pool_tokens`, which always win.
pub fn keeps_layers(launch: &ModelLaunch) -> bool {
    launch.context_auto && !launch.pool_fixed
}

/// How often one expert of one layer was routed to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpertUse {
    pub layer: u32,
    pub expert: u32,
    pub hits: u64,
}

/// The experts chosen for the GPU.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HotExperts {
    /// `(layer, expert)`, the most used first.
    pub on_gpu: Vec<(u32, u32)>,
    /// The share of the recorded routings that land on them, from 0 to 1.
    pub hit_rate: f64,
}

/// Places the most used experts of a recorded routing histogram in `gpu_bytes` of GPU memory,
/// each taking `bytes_per_expert`. Entries of one expert are added up; an expert never routed to
/// is not placed, and nothing is when the size is unknown (0).
pub fn place_hot_experts(
    histogram: &[ExpertUse],
    bytes_per_expert: u64,
    gpu_bytes: u64,
) -> HotExperts {
    let mut hits: BTreeMap<(u32, u32), u64> = BTreeMap::new();
    for used in histogram {
        let entry = hits.entry((used.layer, used.expert)).or_default();
        *entry = entry.saturating_add(used.hits);
    }
    let total: u128 = hits.values().map(|&hits| u128::from(hits)).sum();
    let mut ranked: Vec<((u32, u32), u64)> =
        hits.into_iter().filter(|(_, hits)| *hits > 0).collect();
    // Stable: experts used equally often stay in layer and expert order.
    ranked.sort_by_key(|(_, hits)| Reverse(*hits));
    let room = gpu_bytes.checked_div(bytes_per_expert).unwrap_or(0);
    ranked.truncate(usize::try_from(room).unwrap_or(usize::MAX));
    let placed: u128 = ranked.iter().map(|(_, hits)| u128::from(*hits)).sum();
    HotExperts {
        on_gpu: ranked.into_iter().map(|(expert, _)| expert).collect(),
        hit_rate: if total == 0 {
            0.0
        } else {
            placed as f64 / total as f64
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{GROW_ALIGN, MIN_FIT_TOKENS};
    use crate::planner::{
        Budget, Experts, Footprint, RUNTIME_OVERHEAD_BYTES, place, runtime_overhead,
    };
    use imperium_config::CpuMoeLayers;

    const GIB: u64 = 1024 * 1024 * 1024;
    const MB: u64 = 1_000_000;
    const LIMIT: u32 = 262_144;

    fn card(vram_gib: u64) -> Budget {
        Budget {
            vram_bytes: vram_gib * GIB,
            ram_bytes: 40_000 * MB,
            unified: false,
        }
    }

    /// Qwen3-Coder-30B-A3B Q4_K_M: 48 layers of 128 experts, 17.0 GB of them and 0.7 GB besides;
    /// the KV cache takes 96 KiB a token (4 KV heads of 128, K and V at f16).
    fn qwen3_coder_30b(tokens: u32) -> Footprint {
        Footprint {
            host_bytes: 0,
            weights_bytes: 17_700 * MB,
            kv_bytes: 98_304 * u64::from(tokens),
            layers: Some(48),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts {
                per_layer_bytes: 17_000 * MB / 48,
                first_layer: 0,
                layers: 48,
                in_ram: CpuMoeLayers::Auto,
            },
        }
    }

    /// Qwen4-35B-A3B Q3_K_M: 41 layers of 256 experts, 15.72 GB of them and 1.65 GB besides;
    /// 20 KiB of KV a token (10 attention layers).
    fn qwen4_35b(tokens: u32) -> Footprint {
        Footprint {
            host_bytes: 0,
            weights_bytes: 17_370 * MB,
            kv_bytes: 20_480 * u64::from(tokens),
            layers: Some(41),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts {
                per_layer_bytes: 15_720 * MB / 41,
                first_layer: 0,
                layers: 41,
                in_ram: CpuMoeLayers::Auto,
            },
        }
    }

    const MODELS: [fn(u32) -> Footprint; 2] = [qwen3_coder_30b, qwen4_35b];

    fn experts(experts: bool) -> Keep {
        Keep {
            experts,
            layers: false,
        }
    }

    fn ceiling(footprint: fn(u32) -> Footprint, vram_gib: u64, keep_experts: bool) -> u32 {
        fit_pool(MIN_FIT_TOKENS, LIMIT, experts(keep_experts), |t| {
            place(footprint(t), card(vram_gib))
        })
    }

    fn experts_in_ram(footprint: fn(u32) -> Footprint, vram_gib: u64, tokens: u32) -> u32 {
        place(footprint(tokens), card(vram_gib))
            .expect("fits")
            .cpu_moe_layers
    }

    #[test]
    fn the_context_first_ceiling_pushes_experts_to_ram() {
        for footprint in MODELS {
            let long = ceiling(footprint, 15, false);
            assert!(
                experts_in_ram(footprint, 15, long)
                    > experts_in_ram(footprint, 15, MOE_MIN_CONTEXT),
                "{long} tokens costs experts"
            );
        }
    }

    #[test]
    fn the_speed_ceiling_keeps_the_experts_the_floor_leaves_on_the_gpu() {
        for footprint in MODELS {
            let floor = experts_in_ram(footprint, 15, MOE_MIN_CONTEXT);
            let fast = ceiling(footprint, 15, true);
            assert!(fast >= MOE_MIN_CONTEXT, "the floor remains: {fast}");
            assert_eq!(
                experts_in_ram(footprint, 15, fast),
                floor,
                "at {fast} tokens"
            );
            assert!(fast < ceiling(footprint, 15, false));
            // A little more would move an expert layer to RAM.
            let more = fast + 2 * GROW_ALIGN;
            assert!(more > LIMIT || experts_in_ram(footprint, 15, more) > floor);
        }
    }

    #[test]
    fn a_model_whose_experts_all_fit_still_grows_until_one_would_move() {
        // 6 GiB of weights, 5 GiB of them experts: the 15 GiB card holds every expert beside a
        // long pool; the ceiling is where the first would spill.
        let small = |tokens: u32| Footprint {
            host_bytes: 0,
            weights_bytes: 6 * GIB,
            kv_bytes: 98_304 * u64::from(tokens),
            layers: Some(48),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts {
                per_layer_bytes: 5 * GIB / 48,
                first_layer: 0,
                layers: 48,
                in_ram: CpuMoeLayers::Auto,
            },
        };
        let placed = |tokens| place(small(tokens), card(15));
        let fast = fit_pool(MIN_FIT_TOKENS, LIMIT, experts(true), placed);
        assert_eq!(placed(fast).unwrap().cpu_moe_layers, 0);
        assert!(fast > MOE_MIN_CONTEXT);
        assert!(fit_pool(MIN_FIT_TOKENS, LIMIT, experts(false), placed) >= fast);
    }

    /// The 35B model of the log of 24 December (Q3, 41 layers) as it was counted then: its
    /// 11.5 GB input table with the layers, 5,760 bytes of KV and 16 KiB of buffers a token.
    fn logged_35b(tokens: u32) -> Footprint {
        Footprint {
            host_bytes: 0,
            weights_bytes: 30_881_001_760,
            kv_bytes: 5_760 * u64::from(tokens),
            layers: Some(41),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: runtime_overhead(u64::from(tokens), Some(2048), Some(248_320)),
            experts: Experts {
                per_layer_bytes: 16_592_666_624 / 41,
                first_layer: 0,
                layers: 41,
                in_ram: CpuMoeLayers::Auto,
            },
        }
    }

    #[test]
    fn the_pool_of_a_split_model_takes_no_layer_a_working_context_leaves_it() {
        // The 16 GB card as the log read it: 13,110 MiB free, 42,387 MiB of RAM.
        let budget = Budget {
            vram_bytes: 13_110 * 1024 * 1024,
            ram_bytes: 42_387 * 1024 * 1024,
            unified: false,
        };
        let placed = |tokens| place(logged_35b(tokens), budget);
        let sized = |layers| {
            let keep = Keep {
                experts: false,
                layers,
            };
            fit_pool(MIN_FIT_TOKENS, 1 << 24, keep, placed)
        };
        // Sized to all the memory there is, the pool left one layer on the GPU: the logged load.
        assert_eq!(sized(false), 739_282);
        assert_eq!(placed(739_282).unwrap().gpu_layers, 1);
        let pool = sized(true);
        assert!((MOE_MIN_CONTEXT..100_000).contains(&pool), "{pool}");
        assert_eq!(placed(pool).unwrap().gpu_layers, 15);
        // Without a GPU there is no layer to keep: the pool is what the RAM takes, as before.
        let cpu = Budget {
            vram_bytes: 0,
            ..budget
        };
        let on_cpu = |layers| {
            let keep = Keep {
                experts: false,
                layers,
            };
            fit_pool(MIN_FIT_TOKENS, 1 << 24, keep, |t| place(logged_35b(t), cpu))
        };
        assert_eq!(on_cpu(true), on_cpu(false));
    }

    #[test]
    fn a_dense_model_is_sized_as_before() {
        let dense = |tokens: u32| Footprint {
            host_bytes: 0,
            weights_bytes: 8 * GIB,
            kv_bytes: 131_072 * u64::from(tokens),
            layers: Some(32),
            max_gpu_layers: None,
            draft: Default::default(),
            overhead_bytes: RUNTIME_OVERHEAD_BYTES,
            experts: Experts::default(),
        };
        let placed = |tokens| place(dense(tokens), card(15));
        let ceiling = fit_pool(MIN_FIT_TOKENS, LIMIT, experts(false), placed);
        assert_eq!(
            ceiling,
            largest_fitting(MIN_FIT_TOKENS, LIMIT, |t| {
                placed(t).is_some_and(|p| p.all_layers_on_gpu)
            })
        );
        assert!(ceiling > 8192);
    }

    #[test]
    fn speed_never_gives_less_than_context_up_to_the_floor() {
        // Cards where the floor does not fit whole (the placement falls to partial offload, or
        // to nothing): the constraint is dropped, so the ceiling is the context-first one.
        for footprint in MODELS {
            for vram_gib in [2, 3, 4, 5, 6, 8, 10, 12, 15, 16] {
                let (speed, context) = (
                    ceiling(footprint, vram_gib, true),
                    ceiling(footprint, vram_gib, false),
                );
                assert!(speed <= context, "{vram_gib} GiB: {speed} vs {context}");
                if context <= MOE_MIN_CONTEXT {
                    assert_eq!(speed, context, "{vram_gib} GiB");
                } else {
                    assert!(speed >= MOE_MIN_CONTEXT, "{vram_gib} GiB: {speed}");
                }
            }
        }
    }

    #[test]
    fn a_floor_that_does_not_fit_at_all_changes_nothing() {
        // 4 GiB: Qwen3-Coder is whole at 1,024 tokens but not at 65,536.
        let whole = |t| place(qwen3_coder_30b(t), card(4));
        assert!(whole(MIN_FIT_TOKENS).unwrap().all_layers_on_gpu);
        assert!(!whole(MOE_MIN_CONTEXT).is_some_and(|p| p.all_layers_on_gpu));
        assert_eq!(
            ceiling(qwen3_coder_30b, 4, true),
            ceiling(qwen3_coder_30b, 4, false)
        );
        assert!(ceiling(qwen3_coder_30b, 4, true) > MIN_FIT_TOKENS);
    }

    #[test]
    fn a_pinned_expert_count_never_changes_with_the_pool() {
        let pinned = |tokens| {
            let mut footprint = qwen3_coder_30b(tokens);
            footprint.experts.in_ram = CpuMoeLayers::Layers(20);
            place(footprint, card(15))
        };
        assert_eq!(
            fit_pool(MIN_FIT_TOKENS, LIMIT, experts(true), pinned),
            fit_pool(MIN_FIT_TOKENS, LIMIT, experts(false), pinned)
        );
    }

    #[test]
    fn a_pool_that_does_not_fit_even_the_least_is_the_least() {
        assert_eq!(fit_pool(1024, 4096, experts(true), |_| None), 1024);
    }

    #[test]
    fn a_ceiling_below_the_floor_is_the_models_own() {
        // `hi` under the floor: the split at `hi` is the constraint, a no-op.
        let (hi, placed) = (16_384, |t| place(qwen3_coder_30b(t), card(15)));
        assert_eq!(
            fit_pool(MIN_FIT_TOKENS, hi, experts(true), placed),
            fit_pool(MIN_FIT_TOKENS, hi, experts(false), placed)
        );
    }

    #[test]
    fn the_most_used_experts_go_on_the_gpu_and_the_hit_rate_is_reported() {
        let used = |layer, expert, hits| ExpertUse {
            layer,
            expert,
            hits,
        };
        let histogram = [
            used(0, 0, 10),
            used(0, 1, 50),
            used(1, 0, 30),
            used(1, 1, 0),
            used(0, 0, 10),
        ];
        let hot = place_hot_experts(&histogram, GIB, 2 * GIB + 1);
        assert_eq!(hot.on_gpu, [(0, 1), (1, 0)]);
        assert_eq!(hot.hit_rate, 0.8);
        let all = place_hot_experts(&histogram, GIB, 64 * GIB);
        assert_eq!((all.on_gpu.len(), all.hit_rate), (3, 1.0));
        assert_eq!(place_hot_experts(&histogram, 0, GIB), HotExperts::default());
        assert_eq!(place_hot_experts(&[], GIB, GIB), HotExperts::default());
    }
}
