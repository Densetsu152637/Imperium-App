//! The 35B mixture-of-experts model of the log of 24 December on its 16 GB card: 16 slots, a pool
//! of 739,282 tokens and one layer on the GPU, then a restart while the reply waited.

use super::*;
use crate::moe_fit::MOE_MIN_CONTEXT;
use imperium_config::{ContextLimit, MoeContextPolicy};

const LAYERS: u64 = 41;
/// The logged pool, sized to all the memory the machine had.
const LOGGED_POOL: u32 = 739_282;

/// The model as its two files' headers describe it: 30.9 GB, of which 16.6 GB are experts and
/// 11.5 GB the per-layer token embeddings.
pub(super) fn logged_model() -> LocalModel {
    LocalModel {
        size_bytes: 30_881_001_760,
        info: GgufInfo {
            block_count: Some(LAYERS),
            embedding_length: Some(2048),
            vocab_size: Some(248_320),
            head_count: Some(16),
            head_count_kv: Some(2),
            key_length: Some(256),
            value_length: Some(256),
            context_length: Some(1_048_576),
            full_attention_interval: Some(4),
            ssm: true,
            ssm_inner_size: Some(4096),
            ssm_state_size: Some(128),
            ssm_conv_kernel: Some(4),
            expert_layer_bytes: vec![16_592_666_624 / LAYERS; 41],
            host_tensor_bytes: 11_520_258_048,
            ..GgufInfo::default()
        },
        ..model("main", 0)
    }
}

/// The card with `vram_mib` free and the RAM the log gives.
pub(super) fn logged_card(vram_mib: u64) -> Hardware {
    Hardware {
        gpus: vec![Gpu {
            name: "test".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 16_303 * MIB,
            vram_free_bytes: vram_mib * MIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: 42_387 * MIB,
        ..hardware()
    }
}

fn started(model: LocalModel, own: LocalModelSettings) -> (Arc<Supervisor>, Arc<FakeLauncher>) {
    started_with(13_110, model, own)
}

/// [`started`] while other programs leave `vram_mib` of the card free.
fn started_with(
    vram_mib: u64,
    model: LocalModel,
    own: LocalModelSettings,
) -> (Arc<Supervisor>, Arc<FakeLauncher>) {
    let mut settings = settings();
    settings.context = ContextLimit::Auto;
    settings.initial_pool = ContextLimit::Auto;
    settings.parallel = 1;
    settings.slots = None;
    settings.max_output_tokens = 0;
    settings.models.insert(
        "main".into(),
        LocalModelSettings {
            cache_type_k: Some("q4_0".into()),
            cache_type_v: Some("q4_0".into()),
            ..own
        },
    );
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = Supervisor::start(
        vec![model],
        settings,
        Runtimes::default(),
        &logged_card(vram_mib),
        Arc::clone(&launcher) as Arc<dyn Launcher>,
    );
    (supervisor, launcher)
}

fn with(policy: MoeContextPolicy) -> LocalModelSettings {
    LocalModelSettings {
        moe_context_policy: Some(policy),
        ..LocalModelSettings::default()
    }
}

/// An agent's call with the prompt the log restored for it.
fn call() -> LocalRequest {
    LocalRequest {
        prompt_tokens: Some(25_157),
        ..LocalRequest::default()
    }
}

/// Every layer is on the GPU at the first load whichever way the experts are placed, and nothing
/// restarts the model afterwards: not a call long after the load, nor more free memory.
#[tokio::test(start_paused = true)]
async fn the_logged_model_loads_once_with_every_layer_on_the_gpu() {
    for policy in [MoeContextPolicy::Speed, MoeContextPolicy::Context] {
        let (supervisor, launcher) = started(logged_model(), with(policy));
        let launch = supervisor.launch("main");
        assert_eq!(launch.slots, 16);
        assert!(launch.pool_tokens < LOGGED_POOL, "{}", launch.pool_tokens);
        for _ in 0..3 {
            drop(
                supervisor
                    .acquire_with("main", "s/root", call())
                    .await
                    .unwrap(),
            );
            let loaded = supervisor.loaded();
            assert!(loaded[0].all_layers_on_gpu, "{policy}: {loaded:?}");
            assert!(!loaded[0].squeezed, "{policy}: {loaded:?}");
            assert_eq!(loaded[0].pool_tokens, launch.pool_tokens, "{policy}");
            tokio::time::advance(Duration::from_secs(103)).await;
            supervisor.set_budget(
                Budget {
                    vram_bytes: 15_205 * MIB,
                    ram_bytes: 42_387 * MIB,
                    unified: false,
                },
                Reason::Budget,
            );
            assert!(supervisor.rebalance_gpu().await.is_empty());
        }
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 1, "{policy}");
    }
}

/// Under `context` it is a long memory: one load with all 41 layers on the GPU, the experts in
/// RAM and the longest pool that leaves.
#[tokio::test(start_paused = true)]
async fn the_logged_model_gets_a_long_memory_under_context() {
    let (supervisor, launcher) = started(logged_model(), with(MoeContextPolicy::Context));
    let launch = supervisor.launch("main");
    assert_eq!((launch.slots, launch.context), (16, 411_622));
    for _ in 0..3 {
        drop(
            supervisor
                .acquire_with("main", "s/root", call())
                .await
                .unwrap(),
        );
        let loaded = supervisor.loaded().remove(0);
        assert!(loaded.all_layers_on_gpu, "{loaded:?}");
        assert_eq!((loaded.pool_tokens, loaded.cpu_moe_layers), (411_622, 41));
        tokio::time::advance(Duration::from_secs(600)).await;
        assert!(supervisor.rebalance_gpu().await.is_empty());
    }
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    let args = lock(&launcher.launched)[0].1.join(" ");
    assert!(args.contains("--ctx-size 411622 "), "{args}");
    assert!(args.contains("--n-gpu-layers 999"), "{args}");
    assert!(args.contains("--n-cpu-moe 41"), "{args}");
}

/// With the experts first, about half of them are on the GPU beside a working context.
#[test]
fn the_logged_model_keeps_experts_on_the_gpu_before_the_pool() {
    let (supervisor, _) = started(logged_model(), with(MoeContextPolicy::Speed));
    let launch = supervisor.launch("main");
    let placed = supervisor.placement_when_idle(&logged_model()).unwrap();
    assert!(
        (MOE_MIN_CONTEXT..100_000).contains(&launch.pool_tokens),
        "{}",
        launch.pool_tokens
    );
    assert!(
        (20..=24).contains(&placed.cpu_moe_layers),
        "{placed:?} at {}",
        launch.pool_tokens
    );
    let wide = started(logged_model(), with(MoeContextPolicy::Context)).0;
    let spilled = wide.placement_when_idle(&logged_model()).unwrap();
    assert!(
        spilled.cpu_moe_layers > placed.cpu_moe_layers,
        "{spilled:?}"
    );
}

/// Less free memory than at the start (8,688 MiB, the reading in the log) moves experts, not the
/// window the agents were given.
#[tokio::test]
async fn less_free_memory_at_a_later_load_keeps_the_window() {
    let (supervisor, _) = started(logged_model(), with(MoeContextPolicy::Speed));
    let window = supervisor.launch("main").context;
    supervisor.set_budget(
        Budget {
            vram_bytes: 8_688 * MIB,
            ram_bytes: 42_387 * MIB,
            unified: false,
        },
        Reason::Budget,
    );
    drop(
        supervisor
            .acquire_with("main", "s/root", call())
            .await
            .unwrap(),
    );
    let loaded = supervisor.loaded();
    assert!(loaded[0].all_layers_on_gpu, "{loaded:?}");
    assert_eq!((loaded[0].pool_tokens, loaded[0].squeezed), (window, false));
}

/// A model that is split whatever its pool keeps its layers too, and is not restarted while a
/// call waits for one or two more of them, nor for more of them with a smaller window.
#[tokio::test(start_paused = true)]
async fn a_split_model_is_not_restarted_for_a_few_layers() {
    // 20 GiB of dense weights in 40 layers on the same card.
    let split = LocalModel {
        info: GgufInfo {
            block_count: Some(40),
            embedding_length: Some(2048),
            context_length: Some(262_144),
            head_count_kv: Some(4),
            ..model("main", 20).info
        },
        ..model("main", 20)
    };
    let (supervisor, launcher) = started(split, LocalModelSettings::default());
    let first = {
        drop(
            supervisor
                .acquire_with("main", "s/root", call())
                .await
                .unwrap(),
        );
        supervisor.loaded().remove(0)
    };
    assert!(
        !first.all_layers_on_gpu && first.gpu_layers > 10,
        "{first:?}"
    );
    assert!(first.pool_tokens >= MOE_MIN_CONTEXT, "{first:?}");
    tokio::time::advance(Duration::from_secs(600)).await;
    supervisor.set_budget(
        Budget {
            vram_bytes: (13_110 + 1_200) * MIB,
            ram_bytes: 42_387 * MIB,
            unified: false,
        },
        Reason::Budget,
    );
    drop(
        supervisor
            .acquire_with("main", "s/root", call())
            .await
            .unwrap(),
    );
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    assert_eq!(supervisor.loaded()[0].pool_tokens, first.pool_tokens);
}

/// A dense model has nothing but its pool to give: the load that cuts it says so.
#[tokio::test]
async fn a_window_cut_at_a_load_is_reported() {
    let dense = LocalModel {
        info: GgufInfo {
            context_length: Some(262_144),
            ..model("main", 6).info
        },
        ..model("main", 6)
    };
    let (supervisor, _) = started(dense, LocalModelSettings::default());
    let wanted = supervisor.launch("main").pool_tokens;
    let mut moves = supervisor.moves();
    supervisor.set_budget(
        Budget {
            vram_bytes: 9_000 * MIB,
            ram_bytes: 42_387 * MIB,
            unified: false,
        },
        Reason::Budget,
    );
    drop(supervisor.acquire("main", "s/root").await.unwrap());
    let loaded = supervisor.loaded().remove(0);
    assert!(loaded.squeezed && loaded.all_layers_on_gpu, "{loaded:?}");
    let detail = std::iter::from_fn(|| moves.try_recv().ok())
        .find(|moved| matches!(moved.action, Action::Load { .. }))
        .and_then(|moved| moved.detail)
        .unwrap();
    assert!(
        detail.contains(&format!("(cut from {wanted} to fit the memory free now)")),
        "{detail}"
    );
}

pub(super) fn free_vram(supervisor: &Supervisor, vram_mib: u64) {
    supervisor.set_budget(
        Budget {
            vram_bytes: vram_mib * MIB,
            ram_bytes: 42_387 * MIB,
            unified: false,
        },
        Reason::Budget,
    );
}

/// 10 GiB of dense weights in 40 layers that 15 GiB hold whole beside a pool of about 50k tokens.
fn dense_10_gib() -> LocalModel {
    LocalModel {
        info: GgufInfo {
            block_count: Some(40),
            head_count_kv: Some(16),
            context_length: Some(262_144),
            ..model("main", 10).info
        },
        ..model("main", 10)
    }
}

/// A model started while a game held the GPU moves to it once when the game closes, though its
/// whole-GPU pool is smaller than the one it got in RAM, and is then left alone.
#[tokio::test(start_paused = true)]
async fn a_model_started_beside_a_game_moves_to_the_gpu_once_it_is_free() {
    // No layer fits beside the game, or three of them do.
    for (free_mib, layers, by_a_call) in [
        (512, 0, true),
        (512, 0, false),
        (2_048, 3, true),
        (2_048, 3, false),
    ] {
        let (supervisor, launcher) =
            started_with(free_mib, dense_10_gib(), LocalModelSettings::default());
        let call = || supervisor.acquire_with("main", "s/root", call());
        drop(call().await.unwrap());
        let in_ram = supervisor.loaded().remove(0);
        assert_eq!(in_ram.gpu_layers, layers);
        assert!(in_ram.pool_tokens > 100_000, "{in_ram:?}");
        tokio::time::advance(Duration::from_secs(600)).await;
        free_vram(&supervisor, 15_360);
        if by_a_call {
            drop(call().await.unwrap());
        } else {
            assert_eq!(supervisor.rebalance_gpu().await.len(), 1);
            while supervisor.loaded().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        let moved = supervisor.loaded().remove(0);
        assert!(moved.all_layers_on_gpu, "{moved:?}");
        assert!(moved.pool_tokens < MOE_MIN_CONTEXT, "{moved:?}");
        for _ in 0..3 {
            tokio::time::advance(Duration::from_secs(600)).await;
            assert!(supervisor.rebalance_gpu().await.is_empty());
            drop(call().await.unwrap());
        }
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn a_smaller_pool_is_taken_only_to_leave_the_cpu_and_never_under_a_call() {
    let supervisor = started(dense_10_gib(), LocalModelSettings::default()).0;
    let model = dense_10_gib();
    let on_gpu = |layers: u32| Placement {
        gpu_layers: layers,
        all_layers_on_gpu: layers == u32::MAX,
        vram_bytes: 0,
        ram_bytes: 0,
        required_bytes: 0,
        cpu_moe_layers: 0,
    };
    let whole = on_gpu(u32::MAX);
    let worth = |from: u32, to: &Placement, pool: u32| {
        supervisor.worth_moving(&model, (&on_gpu(from), 200_000), (to, pool))
    };
    // No smaller a pool: clearly more layers are enough.
    assert!(worth(10, &on_gpu(20), 200_000));
    assert!(!worth(10, &on_gpu(11), 200_000));
    // A smaller one: to every layer beside a working context, or from none.
    assert!(!worth(10, &on_gpu(20), 100_000));
    assert!(worth(10, &whole, MOE_MIN_CONTEXT));
    assert!(!worth(10, &whole, MOE_MIN_CONTEXT - 1));
    assert!(worth(0, &on_gpu(20), 20_000));
    // The largest call lately settles what is enough.
    lock(&supervisor.memory).called("main", 40_000);
    assert!(worth(10, &whole, 40_000));
    assert!(!worth(10, &whole, 39_999));
    assert!(!worth(0, &whole, 39_999));
}

/// What a benchmark measured is what the same split is planned with afterwards, over or under the
/// estimate: the weights in RAM are no part of either.
#[tokio::test]
async fn a_measured_peak_is_planned_as_measured() {
    for permille in [950, 1_040] {
        let (supervisor, _) = started(logged_model(), with(MoeContextPolicy::Speed));
        supervisor.set_calibration(Arc::new(Calibration::in_memory("test")));
        drop(supervisor.acquire("main", "s/root").await.unwrap());
        let loaded = supervisor.loaded().remove(0);
        assert!(loaded.cpu_moe_layers > 0, "{loaded:?}");
        let launch = ModelLaunch {
            pool_tokens: loaded.pool_tokens,
            ..supervisor.launch("main")
        };
        let on_gpu = |footprint: Footprint| {
            footprint.required_bytes()
                - footprint.host_bytes
                - footprint.experts.bytes_in_first(loaded.cpu_moe_layers)
        };
        let model = logged_model();
        let estimate = Footprint::of(&model, &launch);
        let fixed = on_gpu(estimate) - estimate.kv_bytes;
        let peak = fixed / 1000 * permille + estimate.kv_bytes;
        supervisor
            .record_measured_memory("main", Some(0), Some(peak))
            .expect("recorded");
        let correction = supervisor.memory_factor("main", false);
        let planned = on_gpu(drafted_footprint(&model, &launch, None, false, correction));
        assert!(
            planned.abs_diff(peak) <= fixed / 500,
            "{permille}: {planned} against {peak}"
        );
    }
}

/// A plan that runs out of GPU memory is not tried again as it was: more experts go to RAM, the
/// window stays, and the next load starts with the plan that worked.
#[tokio::test]
async fn a_plan_that_does_not_fit_is_made_smaller_and_remembered() {
    let (supervisor, launcher) = started(logged_model(), with(MoeContextPolicy::Speed));
    let first = supervisor.placement_when_idle(&logged_model()).unwrap();
    let least = first.cpu_moe_layers + 1;
    launcher.least_cpu_moe.store(least, Ordering::SeqCst);
    let mut moves = supervisor.moves();
    drop(
        supervisor
            .acquire_with("main", "s/root", call())
            .await
            .unwrap(),
    );
    let loaded = supervisor.loaded().remove(0);
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
    assert!(loaded.all_layers_on_gpu && loaded.cpu_moe_layers >= least);
    assert!(loaded.pool_tokens >= MOE_MIN_CONTEXT, "{loaded:?}");
    assert!(
        !loaded.stale,
        "the smaller plan is the one its settings give"
    );
    let detail = std::iter::from_fn(|| moves.try_recv().ok())
        .find_map(|moved| moved.detail)
        .unwrap();
    assert!(
        detail.contains("1024 MiB of GPU memory left free"),
        "{detail}"
    );

    supervisor.unload("main").await.unwrap();
    drop(supervisor.acquire("main", "s/root").await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
    assert_eq!(supervisor.loaded()[0].cpu_moe_layers, loaded.cpu_moe_layers);

    // A change to the model's settings gives it a fresh start.
    supervisor.set_model_settings(BTreeMap::new());
    assert_eq!(supervisor.memory_factor("main", false), Correction::NONE);
}

/// When no smaller plan starts either, the load fails after a few and nothing is remembered.
#[tokio::test]
async fn a_model_that_never_fits_fails_after_a_few_smaller_plans() {
    let (supervisor, launcher) = started(logged_model(), with(MoeContextPolicy::Speed));
    launcher.least_cpu_moe.store(u32::MAX, Ordering::SeqCst);
    let error = supervisor.acquire("main", "s/root").await.unwrap_err();
    assert!(error.contains("could not start"), "{error}");
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
    let plans: HashSet<Vec<String>> = lock(&launcher.launched)
        .iter()
        .map(|(_, args)| args.clone())
        .collect();
    assert_eq!(plans.len(), 3, "each start had a plan of its own");
    assert_eq!(supervisor.memory_factor("main", false), Correction::NONE);
}

/// A memory reading as the controller adds it up while the logged model runs: what is free beside
/// what its server really takes, plus what it is said to hold.
fn refresh(supervisor: &Supervisor, card_mib: u64) {
    let loaded = supervisor.loaded().remove(0);
    let launch = ModelLaunch {
        pool_tokens: loaded.pool_tokens,
        ..supervisor.launch("main")
    };
    let needs = Footprint::of(&logged_model(), &launch);
    let takes = needs.required_bytes()
        - needs.host_bytes
        - needs.experts.bytes_in_first(loaded.cpu_moe_layers);
    free_vram(
        supervisor,
        (card_mib * MIB - takes + loaded.vram_bytes) / MIB,
    );
}

fn expert_layers_in_ram(supervisor: &Supervisor) -> u32 {
    supervisor.loaded()[0].cpu_moe_layers
}

/// What a plan leaves free is not counted as held, so a memory reading does not hand it out
/// again: a restart gets the plan that worked, on the first try.
#[tokio::test(start_paused = true)]
async fn a_reserve_survives_a_memory_reading_and_is_not_held() {
    let (supervisor, launcher) = started(logged_model(), with(MoeContextPolicy::Speed));
    let whole = supervisor.placement_when_idle(&logged_model()).unwrap();
    launcher
        .least_cpu_moe
        .store(whole.cpu_moe_layers + 1, Ordering::SeqCst);
    drop(supervisor.acquire("main", "s/root").await.unwrap());
    let worked = expert_layers_in_ram(&supervisor);
    let held = supervisor.loaded()[0].vram_bytes;
    assert!(held + 1024 * MIB <= 13_110 * MIB, "{} MiB held", held / MIB);
    for launches in 3..6 {
        refresh(&supervisor, 13_110);
        supervisor.unload("main").await.unwrap();
        drop(supervisor.acquire("main", "s/root").await.unwrap());
        assert_eq!(launcher.launches.load(Ordering::SeqCst), launches);
        assert_eq!(expert_layers_in_ram(&supervisor), worked);
    }
}

/// Running out again and again never leaves more than 3 GiB free, and what it leaves free is let
/// go after an hour, or once the GPU has got as much more.
#[tokio::test(start_paused = true)]
async fn a_reserve_is_capped_and_let_go() {
    let (supervisor, launcher) = started(logged_model(), with(MoeContextPolicy::Speed));
    let whole = supervisor
        .placement_when_idle(&logged_model())
        .unwrap()
        .cpu_moe_layers;
    let reload = async || {
        if !supervisor.loaded().is_empty() {
            supervisor.unload("main").await.unwrap();
        }
        supervisor.acquire("main", "s/root").await.map(drop)
    };
    // Each load needs more in RAM than the plan before it.
    let mut left_free = Vec::new();
    for _ in 0..6 {
        let now = supervisor
            .placement_when_idle(&logged_model())
            .unwrap()
            .cpu_moe_layers;
        launcher.least_cpu_moe.store(now + 1, Ordering::SeqCst);
        let _ = reload().await;
        left_free.push(supervisor.reserve_bytes("main") / MIB);
    }
    assert_eq!(left_free, [1024, 2048, 3072, 3072, 3072, 3072]);

    launcher.least_cpu_moe.store(0, Ordering::SeqCst);
    reload().await.unwrap();
    assert!(expert_layers_in_ram(&supervisor) > whole);
    tokio::time::advance(Duration::from_secs(60 * 60)).await;
    // Not while the model runs with that plan.
    drop(supervisor.acquire("main", "s/root").await.unwrap());
    assert!(expert_layers_in_ram(&supervisor) > whole);
    reload().await.unwrap();
    assert_eq!(supervisor.reserve_bytes("main"), 0);
    assert_eq!(expert_layers_in_ram(&supervisor), whole);

    // The game that filled the GPU is closed.
    launcher.least_cpu_moe.store(whole + 1, Ordering::SeqCst);
    reload().await.unwrap();
    assert_eq!(supervisor.reserve_bytes("main"), 1024 * MIB);
    free_vram(&supervisor, 13_110 + 1_023);
    launcher.least_cpu_moe.store(0, Ordering::SeqCst);
    reload().await.unwrap();
    assert_eq!(supervisor.reserve_bytes("main"), 1024 * MIB);
    free_vram(&supervisor, 13_110 + 1_024);
    reload().await.unwrap();
    assert_eq!(supervisor.reserve_bytes("main"), 0);
}

/// The call that would have the model moved counts too: after one of 40k tokens, one of 60k is
/// not moved to a pool of about 50k it does not fit.
#[tokio::test(start_paused = true)]
async fn a_model_is_not_moved_from_under_the_call_that_asks() {
    let (supervisor, launcher) = started_with(512, dense_10_gib(), LocalModelSettings::default());
    let call = |tokens: u32| {
        supervisor.acquire_with(
            "main",
            "s/root",
            LocalRequest {
                // The reply takes the rest.
                prompt_tokens: Some(tokens - context::UNCAPPED_REPLY_TOKENS),
                ..LocalRequest::default()
            },
        )
    };
    drop(call(40_000).await.unwrap());
    tokio::time::advance(Duration::from_secs(600)).await;
    free_vram(&supervisor, 15_360);
    drop(call(60_000).await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    assert_eq!(supervisor.loaded()[0].gpu_layers, 0);
    // An hour after that call the next one that fits moves it.
    tokio::time::advance(Duration::from_secs(60 * 60)).await;
    drop(call(40_000).await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
    let moved = supervisor.loaded().remove(0);
    assert!(moved.all_layers_on_gpu, "{moved:?}");
    assert!((40_000..60_000).contains(&moved.pool_tokens), "{moved:?}");
}

/// The user's test of a model paused after a device loss gets a smaller plan too when it runs out
/// of GPU memory, and lifts the pause once that plan runs.
#[tokio::test(start_paused = true)]
async fn a_test_of_a_paused_model_that_runs_out_of_memory_gets_a_smaller_plan() {
    let (supervisor, launcher) = started(logged_model(), with(MoeContextPolicy::Speed));
    let whole = supervisor.placement_when_idle(&logged_model()).unwrap();
    *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
    assert!(supervisor.acquire("main", "s/root").await.is_err());
    assert!(supervisor.recovery_problem("main").is_some());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);

    *lock(&launcher.start_error) = None;
    let least = whole.cpu_moe_layers + 1;
    launcher.least_cpu_moe.store(least, Ordering::SeqCst);
    drop(
        supervisor
            .acquire_for_test("main", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
    assert!(expert_layers_in_ram(&supervisor) >= least);
    assert_eq!(supervisor.recovery_problem("main"), None);
    drop(supervisor.acquire("main", "s/root").await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
}

/// Another device loss during that test ends it, also when the server blames memory as well: no
/// second plan reaches the GPU, and the pause stays.
#[tokio::test(start_paused = true)]
async fn a_device_loss_during_the_test_of_a_paused_model_tries_no_second_plan() {
    let (supervisor, launcher) = started(logged_model(), with(MoeContextPolicy::Speed));
    *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
    assert!(supervisor.acquire("main", "s/root").await.is_err());

    *lock(&launcher.start_error) =
        Some("failed to allocate Vulkan0 buffer: VK_ERROR_DEVICE_LOST".into());
    assert!(
        supervisor
            .acquire_for_test("main", LocalRequest::default())
            .await
            .is_err()
    );
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
    assert_eq!(supervisor.reserve_bytes("main"), 0);
    let problem = supervisor.recovery_problem("main").unwrap();
    assert!(problem.contains("graphics device loss"), "{problem}");
}
