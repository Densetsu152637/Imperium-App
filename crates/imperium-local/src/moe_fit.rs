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
//!
//! [`MoeContextPolicy::Balanced`] keeps that larger ceiling as the agents' window and moves the pool
//! under it instead ([`balanced_pool`]): it starts at a size that costs few experts, grows when one
//! call needs more, and gives the memory back once nobody needs it ([`shrunk_pool`]).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use crate::context::{MIN_FIT_TOKENS, largest_fitting};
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

/// The pool several agents share under [`MoeContextPolicy::Balanced`] before one call needs more,
/// as long as it costs at most a quarter of the expert layers a working context leaves on the GPU.
pub const SHARED_POOL: u32 = 131_072;

/// What a balanced pool is sized for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PoolDemand {
    /// The most tokens one call needs: its prompt and its reply.
    pub need: u32,
    /// The most tokens wanted at once lately, by the calls running and waiting together.
    pub crowd: u32,
    /// The pool the model runs with; 0 when it is not loaded.
    pub now: u32,
}

/// How far a balanced pool may go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolLimits {
    /// The context window: the most one agent may use.
    pub ceiling: u32,
    /// The largest pool that fits with every layer on the GPU.
    pub room: u32,
}

/// The pool a model is started with under [`MoeContextPolicy::Balanced`]. `experts_on_gpu` is how many
/// expert layers are on the GPU beside a pool of that many tokens, `None` when a layer would have
/// to leave it.
///
/// 1. Calls that fit it share the largest pool up to [`SHARED_POOL`] (or `crowd`) that keeps at
///    least three quarters of the expert layers a pool of [`MOE_MIN_CONTEXT`] leaves on the GPU.
///    When that is none, there is nothing to keep: the pool is the ceiling.
/// 2. A call that needs more, or more than the pool the model runs with, gets a quarter more than
///    it needs, and at least twice the pool the model runs with, so a growing conversation
///    restarts it seldom. A pool close to the ceiling is the ceiling.
/// 3. Tokens that cost no further expert layer are added.
pub fn balanced_pool(
    demand: PoolDemand,
    limits: PoolLimits,
    experts_on_gpu: impl Fn(u32) -> Option<u32>,
) -> u32 {
    let ceiling = limits.ceiling.min(limits.room);
    let base = largest_fitting(MIN_FIT_TOKENS, MOE_MIN_CONTEXT.min(ceiling), |tokens| {
        experts_on_gpu(tokens).is_some()
    });
    let kept = experts_on_gpu(base).unwrap_or(0);
    if kept == 0 {
        return ceiling;
    }
    let most = SHARED_POOL
        .min(ceiling)
        .max(demand.crowd)
        .min(limits.room)
        .max(base);
    let shared = largest_fitting(base, most, |tokens| {
        experts_on_gpu(tokens).is_some_and(|layers| layers.saturating_mul(4) >= kept * 3)
    });
    // A restart for a call is a growth also when the calls could now share a pool that holds it:
    // that one may end just above the call, and the next one would restart the model again.
    let outgrown = demand.now > 0 && demand.need > demand.now;
    let pool = if demand.need > shared || outgrown {
        let grown = demand
            .need
            .saturating_add(demand.need / 4)
            .max(demand.now.saturating_mul(2));
        if grown >= ceiling - ceiling / 8 {
            ceiling
        } else {
            grown.max(shared)
        }
    } else {
        shared
    };
    widened(pool, ceiling, experts_on_gpu)
}

/// The largest pool up to `most` with the expert layers a pool of `pool` leaves on the GPU.
fn widened(pool: u32, most: u32, experts_on_gpu: impl Fn(u32) -> Option<u32>) -> u32 {
    match experts_on_gpu(pool) {
        Some(layers) => {
            largest_fitting(pool, most, |tokens| experts_on_gpu(tokens) == Some(layers))
        }
        None => pool,
    }
}

/// The pool to restart with when a call needs more than the one the model runs with; `None` when
/// it fits or no larger pool is allowed.
pub fn grown_pool(
    demand: PoolDemand,
    limits: PoolLimits,
    experts_on_gpu: impl Fn(u32) -> Option<u32>,
) -> Option<u32> {
    (demand.need > demand.now)
        .then(|| balanced_pool(demand, limits, experts_on_gpu))
        .filter(|&pool| pool > demand.now)
}

/// The pool to restart an idle model with because a live conversation has nearly filled its pool
/// (above 7/8), so its next call does not have to wait for that: the size that call would get.
pub fn early_growth(
    demand: PoolDemand,
    limits: PoolLimits,
    experts_on_gpu: impl Fn(u32) -> Option<u32>,
) -> Option<u32> {
    if demand.need <= demand.now - demand.now / 8 {
        return None;
    }
    let need = demand.need.max(demand.now.saturating_add(1));
    grown_pool(PoolDemand { need, ..demand }, limits, experts_on_gpu)
}

/// The smaller pool an idle model may restart with, in one step: what it would start with, and
/// twice the largest call still remembered, so that call does not grow it again. `None` when
/// that is no smaller. Whether it is worth a restart is [`worth_shrinking`]'s to say.
pub fn shrunk_pool(
    demand: PoolDemand,
    limits: PoolLimits,
    experts_on_gpu: impl Fn(u32) -> Option<u32>,
) -> Option<u32> {
    let start = PoolDemand {
        need: 0,
        now: 0,
        ..demand
    };
    let target = balanced_pool(start, limits, &experts_on_gpu)
        .max(demand.need.saturating_mul(2))
        .min(limits.room);
    let target = widened(target, limits.ceiling, experts_on_gpu);
    (target < demand.now).then_some(target)
}

/// Whether a restart that puts `then` expert layers on the GPU where `now` are is worth it: at
/// least a quarter and at least three more.
pub fn worth_shrinking(now: u32, then: u32) -> bool {
    then >= now.saturating_add(3) && u64::from(then) * 4 >= u64::from(now) * 5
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
    use crate::context::GROW_ALIGN;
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

    /// The logged 35B model as it is counted now: its 11.5 GB input table stays in RAM, and 16
    /// slots of recurrent state take about 1 GiB beside the pool.
    fn logged_35b_now(tokens: u32) -> Footprint {
        Footprint {
            host_bytes: 11_520_258_048,
            kv_bytes: 5_760 * u64::from(tokens) + 1_064_566_784,
            ..logged_35b(tokens)
        }
    }

    /// A model, the longest context it was trained for and the memory free on the card.
    struct Case {
        footprint: fn(u32) -> Footprint,
        budget: Budget,
        limits: PoolLimits,
    }

    impl Case {
        fn new(footprint: fn(u32) -> Footprint, trained: u32, vram_mib: u64) -> Self {
            let budget = Budget {
                vram_bytes: vram_mib * 1024 * 1024,
                ram_bytes: 42_387 * 1024 * 1024,
                unified: false,
            };
            let room = fit_pool(
                MIN_FIT_TOKENS,
                16 * trained.min(1 << 20),
                experts(false),
                |t| place(footprint(t), budget),
            );
            Case {
                footprint,
                budget,
                limits: PoolLimits {
                    ceiling: room.min(trained),
                    room,
                },
            }
        }

        fn on_gpu(&self, tokens: u32) -> Option<u32> {
            let footprint = (self.footprint)(tokens);
            place(footprint, self.budget)
                .filter(|placed| placed.all_layers_on_gpu)
                .map(|placed| footprint.experts.on_gpu(placed.cpu_moe_layers))
        }

        fn pool(&self, need: u32, crowd: u32, now: u32) -> u32 {
            let demand = PoolDemand { need, crowd, now };
            balanced_pool(demand, self.limits, |t| self.on_gpu(t))
        }
    }

    fn balanced_cases() -> Vec<Case> {
        type Model = (fn(u32) -> Footprint, u32);
        let models: [Model; 3] = [
            (logged_35b_now, 1_048_576),
            (qwen4_35b, LIMIT),
            (qwen3_coder_30b, LIMIT),
        ];
        let cards = [8 * 1024, 13 * 1024, 13_110, 15 * 1024, 16 * 1024];
        models
            .into_iter()
            .flat_map(|(model, trained)| cards.map(|vram| Case::new(model, trained, vram)))
            .collect()
    }

    #[test]
    fn a_balanced_pool_starts_with_most_experts_and_reaches_the_ceiling_in_few_steps() {
        for case in balanced_cases() {
            let PoolLimits { ceiling, .. } = case.limits;
            let base = case.on_gpu(MOE_MIN_CONTEXT.min(ceiling)).unwrap();
            let start = case.pool(0, 0, 0);
            assert!(start <= ceiling, "{start} of {ceiling}");
            if base > 0 {
                let kept = case.on_gpu(start).unwrap();
                assert!(kept * 4 >= base * 3, "{kept} of {base} at {start}");
            } else {
                assert_eq!(start, ceiling, "nothing to keep");
            }
            // A conversation that grows one token past its pool each time.
            let (mut pool, mut growths) = (start, 0);
            while pool < ceiling {
                let grown = case.pool(pool + 1, 0, pool);
                assert!(grown > pool, "{pool}");
                pool = grown;
                growths += 1;
            }
            assert!(growths <= 4, "{growths} growths to {ceiling}");
            for need in (10_000..=ceiling).step_by(10_000) {
                for now in [0, start, need - 1] {
                    let pool = case.pool(need, need, now);
                    assert!(
                        (need..=ceiling).contains(&pool),
                        "{need} from {now}: {pool}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_logged_model_starts_with_138k_tokens_and_15_expert_layers() {
        let case = Case::new(logged_35b_now, 1_048_576, 13_110);
        assert_eq!(case.limits.ceiling, 411_622);
        let start = case.pool(0, 0, 0);
        assert!((137_000..140_000).contains(&start), "{start}");
        assert_eq!(case.on_gpu(start), Some(15));
        // One load for a long conversation, not a doubling: 208k tokens and a quarter more.
        let cold = case.pool(208_192, 208_192, 0);
        assert!((260_000..270_000).contains(&cold), "{cold}");
        assert_eq!(case.on_gpu(cold), Some(8));
    }

    #[test]
    fn a_growth_that_the_shared_pool_would_hold_still_doubles() {
        let case = Case::new(logged_35b_now, 1_048_576, 13_110);
        let start = case.pool(0, 0, 0);
        // Two calls at once let the shared pool reach past 150,000 tokens.
        let (need, crowd) = (150_000, 196_664);
        assert!(case.pool(0, crowd, 0) >= need);
        let grown = case.pool(need, crowd, start);
        assert!(grown >= 2 * start, "{grown} from {start}");
    }

    #[test]
    fn a_shrink_always_leaves_room_for_twice_what_is_needed() {
        for case in balanced_cases() {
            let on_gpu = |tokens| case.on_gpu(tokens);
            for need in (0..=case.limits.ceiling).step_by(9_000) {
                for now in [
                    case.pool(need, 0, 0),
                    case.pool(need, 0, need / 2),
                    case.limits.ceiling,
                ] {
                    let demand = PoolDemand {
                        need,
                        crowd: 0,
                        now,
                    };
                    let Some(small) = shrunk_pool(demand, case.limits, on_gpu) else {
                        continue;
                    };
                    assert!(
                        small < now && small >= (2 * need).min(now),
                        "{need}: {small}"
                    );
                    let after = PoolDemand {
                        now: small,
                        ..demand
                    };
                    assert_eq!(grown_pool(after, case.limits, on_gpu), None);
                    assert_eq!(early_growth(after, case.limits, on_gpu), None);
                    assert_eq!(shrunk_pool(after, case.limits, on_gpu), None, "in one step");
                }
            }
        }
        assert!(!worth_shrinking(10, 12) && !worth_shrinking(16, 19) && worth_shrinking(8, 14));
        assert!(worth_shrinking(0, 3));
    }

    /// Two conversations that come and go over a day, with the governor looking every minute: the
    /// idle moves are half an hour apart, across reloads, and none is undone while its cause lives.
    #[test]
    fn a_balanced_pool_does_not_move_back_and_forth_over_a_day() {
        use crate::elastic::{
            BalancedPool, Clock, IDLE_MOVE_EVERY, ManualClock, PoolGovernor, PoolSample, ResizeKind,
        };
        use std::time::Duration;

        let case = Case::new(logged_35b_now, 1_048_576, 13_110);
        let on_gpu = |tokens| case.on_gpu(tokens);
        let clock = ManualClock::default();
        let mut governor = PoolGovernor::default();
        let mut pool = case.pool(0, 0, 0);
        let mut moved: Option<Duration> = None;
        let mut early: Option<Duration> = None;
        let mut moves = 0;
        // What each conversation needed last and when, forgotten after an hour.
        let mut needs = [(0u32, Duration::ZERO); 2];
        for minute in 0..24 * 60u32 {
            let now = clock.now();
            let mut busy = false;
            for (n, need) in (0u32..).zip(&mut needs) {
                // Ten minutes of calls in every 45, or 100, each day's conversation longer.
                let period = 45 + 55 * n;
                if minute % period < 10 {
                    let tokens =
                        20_000 + (minute / period * 37_000 + 9_000 * (minute % period)) % 380_000;
                    *need = (tokens, now);
                    busy = true;
                }
                if now.saturating_sub(need.1) >= Duration::from_secs(60 * 60) {
                    need.0 = 0;
                }
            }
            let need = needs.iter().map(|(tokens, _)| *tokens).max().unwrap();
            let demand = PoolDemand {
                need,
                crowd: need,
                now: pool,
            };
            if busy && let Some(grown) = grown_pool(demand, case.limits, on_gpu) {
                pool = grown;
                // The model is away for a look.
                governor.step(now, &[]);
            }
            let sample = PoolSample {
                model: "m".into(),
                pool_tokens: pool,
                floor: case.limits.ceiling,
                fill: 0.0,
                idle: !busy,
                queued: 0,
                unload_in: None,
                squeezed: false,
                room: None,
                balanced: Some(BalancedPool {
                    grow_to: early_growth(demand, case.limits, on_gpu),
                    shrink_to: shrunk_pool(demand, case.limits, on_gpu).filter(|&tokens| {
                        worth_shrinking(on_gpu(pool).unwrap(), on_gpu(tokens).unwrap())
                    }),
                    moved_ago: moved.map(|at| now - at),
                }),
            };
            for resize in governor.step(now, &[sample]) {
                assert!(!busy);
                assert!(moved.is_none_or(|at| now - at >= IDLE_MOVE_EVERY));
                match resize.kind {
                    ResizeKind::Grow => early = Some(now),
                    ResizeKind::Shrink => {
                        assert!(resize.tokens >= (2 * need).min(case.limits.ceiling));
                        // The conversation that grew it is forgotten by then.
                        assert!(early.is_none_or(|at| now - at >= IDLE_MOVE_EVERY));
                    }
                }
                pool = resize.tokens;
                moved = Some(now);
                moves += 1;
                governor.step(now, &[]);
            }
            clock.advance(Duration::from_secs(60));
        }
        assert!((1..=24).contains(&moves), "{moves}");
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
