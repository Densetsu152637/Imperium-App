use super::*;
use imperium_local::hardware::Gpu;

const GIB: u64 = 1024 * 1024 * 1024;

fn status(id: &str) -> LoadedStatus {
    LoadedStatus {
        cpu_moe_layers: 0,
        model_id: id.into(),
        runtime: "llamacpp".into(),
        base_url: String::new(),
        pid: None,
        slots: 4,
        slots_in_use: 0,
        queued: 0,
        gpu_layers: 32,
        all_layers_on_gpu: true,
        vram_bytes: 4 * GIB,
        ram_bytes: 0,
        idle_for: Some(Duration::from_secs(10)),
        unload_in: None,
        claimed: false,
        cpu_pinned: false,
        context: 8192,
        pool_tokens: 8192,
        pool_reserved_tokens: 0,
        pool_elastic: true,
        squeezed: false,
        stale: false,
        draft: None,
        draft_notice: None,
        crashed: false,
    }
}

#[test]
fn the_plan_unloads_idle_models_and_restarts_stale_ones_only_when_nobody_uses_them() {
    let idle = LoadedStatus {
        idle_for: Some(Duration::from_secs(900)),
        unload_in: Some(Duration::ZERO),
        ..status("idle")
    };
    let recent = status("recent");
    let stale = LoadedStatus {
        stale: true,
        ..status("stale")
    };
    let busy_stale = LoadedStatus {
        stale: true,
        slots_in_use: 1,
        idle_for: None,
        ..status("busy")
    };
    let claimed_idle = LoadedStatus {
        claimed: true,
        idle_for: None,
        ..status("claimed")
    };
    let queued = LoadedStatus {
        queued: 1,
        ..idle.clone()
    };
    let planned = plan(&[idle, recent, stale, busy_stale, claimed_idle, queued]);
    assert_eq!(
        planned,
        [
            Planned {
                action: Action::Unload {
                    model: "idle".into()
                },
                reason: Reason::Idle,
            },
            Planned {
                action: Action::Unload {
                    model: "stale".into()
                },
                reason: Reason::Config,
            },
        ]
    );
}

fn machine(vram_free_gib: u64, ram_gib: u64) -> Hardware {
    Hardware {
        gpus: vec![Gpu {
            name: "gpu".into(),
            vendor: "nvidia".into(),
            vram_total_bytes: 16 * GIB,
            vram_free_bytes: vram_free_gib * GIB,
            driver: None,
        }],
        ram_total_bytes: 64 * GIB,
        ram_available_bytes: ram_gib * GIB,
        cpu_cores: 8,
        unified_memory: false,
        overridden: false,
        vram_overridden: false,
    }
}

fn budget(vram_gib: u64, ram_gib: u64) -> Budget {
    Budget {
        vram_bytes: vram_gib * GIB,
        ram_bytes: ram_gib * GIB,
        unified: false,
    }
}

#[test]
fn the_budget_follows_what_other_programs_hold_and_counts_imperiums_own_models() {
    let start = budget(14, 40);
    // Another program took 6 GiB of the GPU; one of our models holds 4 GiB of it.
    let fresh = machine(4, 30);
    let loaded = [status("ours")];
    assert_eq!(
        refreshed_budget(start, start, &fresh, 0, &loaded, (0, 0)),
        // VRAM: 4 free + 4 ours. RAM is not read while a model is loaded.
        Some(budget(8, 40))
    );
    // It gave the memory back and our model unloaded: both come back.
    assert_eq!(
        refreshed_budget(budget(8, 40), start, &machine(14, 40), 0, &[], (0, 0)),
        Some(start)
    );
    // Noise under the step changes nothing.
    let noisy = Hardware {
        gpus: vec![Gpu {
            vram_free_bytes: 14 * GIB - 100 * 1024 * 1024,
            ..machine(0, 0).gpus[0].clone()
        }],
        ..machine(0, 40)
    };
    assert_eq!(refreshed_budget(start, start, &noisy, 0, &[], (0, 0)), None);
}

#[test]
fn the_vram_budget_never_passes_the_planned_gpus_total() {
    // Memory in use unknown: half of 16 GiB is free, and 10 GiB held on top is past the card.
    let mut fresh = machine(8, 40);
    fresh.gpus[0].vendor = "amd".into();
    let mut held = status("held");
    held.vram_bytes = 10 * GIB;
    let start = budget(16, 40);
    assert_eq!(
        refreshed_budget(budget(8, 40), start, &fresh, 0, &[held], (0, 0)),
        Some(budget(16, 40))
    );
}

#[test]
fn a_failed_gpu_reading_keeps_the_vram_budget() {
    let start = budget(14, 40);
    let no_gpu = Hardware {
        gpus: Vec::new(),
        ..machine(0, 20)
    };
    // RAM moved (nothing loaded), VRAM stays.
    assert_eq!(
        refreshed_budget(start, start, &no_gpu, 0, &[], (0, 0)),
        Some(budget(14, 20))
    );
}

#[test]
fn what_the_local_whisper_holds_is_not_counted_twice() {
    let start = budget(14, 40);
    // The machine reads 2 GiB of VRAM and 3 GiB of RAM short: that is the whisper.
    let fresh = machine(12, 37);
    assert_eq!(
        refreshed_budget(start, start, &fresh, 0, &[], (2 * GIB, 3 * GIB)),
        None,
        "the raw budget already has it; the supervisor takes it off once"
    );
    assert_eq!(
        refreshed_budget(start, start, &fresh, 0, &[], (0, 0)),
        Some(budget(12, 37)),
        "without it counted, the whisper would shrink the budget a second time"
    );
    // With a model loaded the RAM reading is not used, and VRAM adds the model's and the
    // whisper's.
    let loaded = [status("ours")];
    assert_eq!(
        refreshed_budget(
            start,
            start,
            &machine(6, 30),
            0,
            &loaded,
            (2 * GIB, 3 * GIB)
        ),
        Some(budget(12, 40))
    );
}

use std::collections::BTreeMap;
use std::path::PathBuf;

use imperium_api::{LocalModels, LocalRequest};
use imperium_config::{ContextLimit, LlamaCppSettings, LocalModelSettings};
use imperium_local::elastic::ManualClock;
use imperium_local::gguf::GgufInfo;
use imperium_local::residency::Move;
use imperium_local::scan::{Format, LocalModel};
use imperium_local::supervisor::{LaunchFuture, LaunchSpec, Launcher, Runtimes, Server};

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Starts fake servers; the latest one can be made to exit on its own.
#[derive(Debug, Default)]
struct FakeLauncher {
    launches: AtomicUsize,
    latest: std::sync::Mutex<Option<Arc<AtomicBool>>>,
}

impl FakeLauncher {
    fn crash(&self) {
        if let Some(exited) = self.latest.lock().unwrap().as_ref() {
            exited.store(true, Ordering::SeqCst);
        }
    }
}

struct FakeServer(String, Arc<AtomicBool>);

impl Server for FakeServer {
    fn base_url(&self) -> &str {
        &self.0
    }

    fn exited(&self) -> Option<String> {
        self.1
            .load(Ordering::SeqCst)
            .then(|| "the server exited (exit code: 1)".to_string())
    }
}

impl Launcher for FakeLauncher {
    fn launch<'a>(&'a self, spec: &'a LaunchSpec) -> LaunchFuture<'a> {
        Box::pin(async move {
            self.launches.fetch_add(1, Ordering::SeqCst);
            let exited = Arc::new(AtomicBool::new(false));
            *self.latest.lock().unwrap() = Some(Arc::clone(&exited));
            Ok(Box::new(FakeServer(
                format!("http://fake/{}/v1", spec.model_id),
                exited,
            )) as Box<dyn Server>)
        })
    }
}

fn model(id: &str) -> LocalModel {
    LocalModel {
        id: id.into(),
        path: PathBuf::from(format!("{id}.gguf")),
        parts: 1,
        size_bytes: 4 * GIB,
        info: GgufInfo {
            block_count: Some(32),
            embedding_length: Some(4096),
            head_count: Some(32),
            head_count_kv: Some(8),
            ..GgufInfo::default()
        },
        mmproj: None,
        repo: None,
        format: Format::Gguf,
    }
}

fn settings(idle_unload_s: u64) -> LlamaCppSettings {
    LlamaCppSettings {
        backend: "auto".into(),
        custom_path: None,
        find_existing: true,
        auto_install: false,
        update_external: "off".into(),
        check_updates: false,
        prefer_user_build: false,
        idle_unload_s,
        context: 4096.into(),
        parallel: 2,
        cache_type: "f16".into(),
        slots: Some(2),
        pool_tokens: None,
        initial_pool: imperium_config::ContextLimit::Tokens(imperium_config::INITIAL_POOL_TOKENS),
        flash_attn: "auto".into(),
        max_output_tokens: 8192,
        models: BTreeMap::new(),
        max_thinking_tokens: 4096,
        ram_headroom_mb: 0,
        cache_ram_mb: 0,
        swap_cache_mb: 0,
        min_residency_s: 30,
        max_swaps_per_min: 6,
        swap_gain: 2.0,
        gpu_rebalance: true,
        max_wait_s: 600,
        extra_args: Vec::new(),
    }
}

fn start(idle_unload_s: u64) -> Arc<Supervisor> {
    start_with(idle_unload_s, Arc::default())
}

fn start_with(idle_unload_s: u64, launcher: Arc<FakeLauncher>) -> Arc<Supervisor> {
    Supervisor::start(
        vec![model("a"), model("b")],
        settings(idle_unload_s),
        Runtimes::default(),
        &machine(10, 0),
        launcher,
    )
}

#[test]
fn a_crashed_model_is_unloaded_at_once_whoever_holds_it() {
    let crashed = LoadedStatus {
        crashed: true,
        slots_in_use: 1,
        queued: 2,
        claimed: true,
        idle_for: None,
        ..status("crashed")
    };
    assert_eq!(
        plan(&[crashed, status("running")]),
        [Planned {
            action: Action::Unload {
                model: "crashed".into()
            },
            reason: Reason::Crashed,
        }]
    );
}

#[tokio::test]
async fn the_controller_unloads_a_crashed_server_and_the_next_call_loads_it_again() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = start_with(900, Arc::clone(&launcher));
    let controller = ResidencyController::new(&supervisor, None);
    let mut moves = supervisor.moves();
    // The server dies under a call (which fails on its own).
    let lease = supervisor.acquire("a", "s/root").await.unwrap();
    launcher.crash();
    assert_eq!(
        controller.tick().await,
        [Planned {
            action: Action::Unload { model: "a".into() },
            reason: Reason::Crashed,
        }]
    );
    drop(lease);
    assert!(supervisor.loaded().is_empty());
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
    assert!(!supervisor.loaded()[0].crashed);
    assert_eq!(
        drain(&mut moves),
        [
            ("load a".to_string(), Reason::Call),
            ("unload a".to_string(), Reason::Crashed),
            ("load a".to_string(), Reason::Call),
        ]
    );
}

#[tokio::test]
async fn the_controller_shrinks_an_idle_grown_pool_after_the_wait_and_says_why() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut config = settings(900);
    config.context = ContextLimit::Auto;
    let supervisor = Supervisor::start(
        vec![model("a")],
        config,
        Runtimes::default(),
        &machine(10, 0),
        launcher,
    );
    let clock = Arc::new(ManualClock::default());
    let controller = ResidencyController::with_clock(&supervisor, None, clock.clone());
    // A call too big for the starting pool: the model starts with a larger one.
    let request = LocalRequest {
        prompt_tokens: Some(20_000),
        ..LocalRequest::default()
    };
    drop(
        supervisor
            .acquire_with("a", "s/root", request)
            .await
            .unwrap(),
    );
    let grown = supervisor.loaded()[0].pool_tokens;
    assert!(grown > 16_384, "{grown}");
    // The fill is low from the first look, but the wait and the dwell are not up.
    assert!(controller.tick().await.is_empty());
    clock.advance(Duration::from_secs(599));
    assert!(controller.tick().await.is_empty());
    // The dwell is up at 600 s, but the pools were measured a second ago: they are
    // measured at most every `POOL_CHECK`, so the shrink waits for the next measurement.
    clock.advance(Duration::from_secs(1));
    assert!(controller.tick().await.is_empty());
    clock.advance(POOL_CHECK - Duration::from_secs(1));
    let done = controller.tick().await;
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(done[0].reason, Reason::Shrink);
    assert!(
        matches!(&done[0].action, Action::ResizePool { model, tokens } if model == "a" && *tokens < grown),
        "{done:?}"
    );
    // It restarted (nothing ran on it) and is loaded again at once with the smaller pool:
    // a shrink never unloads the model ahead of `idle_unload_s`.
    let loaded = supervisor.loaded();
    assert_eq!(loaded.len(), 1, "{loaded:?}");
    assert_eq!(loaded[0].model_id, "a");
    assert!(loaded[0].pool_tokens < grown, "{loaded:?}");
    assert!(
        matches!(&done[0].action, Action::ResizePool { tokens, .. } if *tokens == loaded[0].pool_tokens),
        "{done:?}"
    );
}

/// A mixture-of-experts model: 8 GiB of weights, 7 GiB of them experts over 32 layers,
/// 128 KiB of KV cache a token, trained for 128K tokens.
fn moe(id: &str) -> LocalModel {
    let mut moe = model(id);
    moe.size_bytes = 8 * GIB;
    moe.info.context_length = Some(131_072);
    moe.info.expert_layer_bytes = vec![7 * GIB / 32; 32];
    moe
}

/// The scheduler moves experts with the pool: a call that grows the pool keeps more layers'
/// experts in RAM (`experts_to_ram`), the pool's shrink brings them back (`experts_to_gpu`),
/// and a model in use is not restarted.
#[tokio::test]
async fn a_growing_pool_moves_experts_to_ram_and_a_shrink_brings_them_back() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut config = settings(900);
    config.context = ContextLimit::Auto;
    let supervisor = Supervisor::start(
        vec![moe("m")],
        config,
        Runtimes::default(),
        &machine(10, 32),
        launcher,
    );
    let clock = Arc::new(ManualClock::default());
    let controller = ResidencyController::with_clock(&supervisor, None, clock.clone());
    let mut moves = supervisor.moves();
    // The starting pool (2 GiB of cache) needs a few layers' experts in RAM on a 10 GiB GPU.
    drop(supervisor.acquire("m", "s/root").await.unwrap());
    let first = supervisor.loaded()[0].clone();
    assert!(first.all_layers_on_gpu, "{first:?}");
    assert!(first.cpu_moe_layers > 0, "{first:?}");
    // A call of 50,000 tokens grows the pool: more layers' experts go to RAM, and every
    // layer stays on the GPU.
    let big = LocalRequest {
        prompt_tokens: Some(50_000),
        ..LocalRequest::default()
    };
    let lease = supervisor.acquire_with("m", "s/root", big).await.unwrap();
    let grown = supervisor.loaded()[0].clone();
    assert!(grown.pool_tokens >= 58_192, "{grown:?}");
    assert!(grown.all_layers_on_gpu, "{grown:?}");
    assert!(grown.cpu_moe_layers > first.cpu_moe_layers, "{grown:?}");
    let seen = drain(&mut moves);
    assert!(
        seen.iter()
            .any(|(action, reason)| action == "resize_pool m" && *reason == Reason::ExpertsToRam),
        "{seen:?}"
    );
    // In use: the pool is not shrunk, however long it sits nearly empty.
    clock.advance(Duration::from_secs(3600));
    assert!(controller.tick().await.is_empty());
    clock.advance(POOL_CHECK);
    assert!(controller.tick().await.is_empty());
    assert_eq!(supervisor.loaded()[0].pool_tokens, grown.pool_tokens);
    drop(lease);
    // Free again: the shrink brings experts back to the GPU, and says so.
    let mut done = Vec::new();
    for _ in 0..3 {
        clock.advance(Duration::from_secs(600) + POOL_CHECK);
        done = controller.tick().await;
        if !done.is_empty() {
            break;
        }
    }
    assert_eq!(done.len(), 1, "{done:?}");
    assert_eq!(done[0].reason, Reason::ExpertsToGpu, "{done:?}");
    let shrunk = supervisor.loaded()[0].clone();
    assert!(shrunk.pool_tokens < grown.pool_tokens, "{shrunk:?}");
    assert!(shrunk.cpu_moe_layers < grown.cpu_moe_layers, "{shrunk:?}");
    assert!(
        drain(&mut moves)
            .iter()
            .any(|(_, reason)| *reason == Reason::ExpertsToGpu)
    );
}

/// A model whose own `extra_args` fix `--n-cpu-moe` keeps that split: the plan, the
/// reported placement and every restart use it, and no move is an expert move.
#[tokio::test]
async fn a_users_own_n_cpu_moe_is_the_split_and_is_never_moved() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut config = settings(900);
    config.context = ContextLimit::Auto;
    config.models.insert(
        "m".into(),
        LocalModelSettings {
            extra_args: Some(vec!["--n-cpu-moe".into(), "4".into()]),
            ..LocalModelSettings::default()
        },
    );
    let supervisor = Supervisor::start(
        vec![moe("m")],
        config,
        Runtimes::default(),
        &machine(10, 32),
        launcher,
    );
    let mut moves = supervisor.moves();
    drop(supervisor.acquire("m", "s/root").await.unwrap());
    assert_eq!(supervisor.loaded()[0].cpu_moe_layers, 4);
    let before = supervisor.loaded()[0].pool_tokens;
    // What a bigger pool would do is not an expert move: the split is the user's.
    assert_eq!(supervisor.split_change("m", 4, before * 4), None);
    let big = LocalRequest {
        prompt_tokens: Some(20_000),
        ..LocalRequest::default()
    };
    drop(supervisor.acquire_with("m", "s/root", big).await.unwrap());
    assert_eq!(supervisor.loaded()[0].cpu_moe_layers, 4);
    let seen = drain(&mut moves);
    assert!(
        !seen
            .iter()
            .any(|(_, reason)| matches!(reason, Reason::ExpertsToRam | Reason::ExpertsToGpu)),
        "{seen:?}"
    );
}

/// A dense model never gets experts in RAM: its pool grows as before.
#[tokio::test]
async fn a_dense_model_never_moves_experts() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut config = settings(900);
    config.context = ContextLimit::Auto;
    let supervisor = Supervisor::start(
        vec![model("d")],
        config,
        Runtimes::default(),
        &machine(10, 32),
        launcher,
    );
    let mut moves = supervisor.moves();
    let big = LocalRequest {
        prompt_tokens: Some(20_000),
        ..LocalRequest::default()
    };
    drop(supervisor.acquire("d", "s/root").await.unwrap());
    drop(supervisor.acquire_with("d", "s/root", big).await.unwrap());
    assert_eq!(supervisor.loaded()[0].cpu_moe_layers, 0);
    let seen = drain(&mut moves);
    assert!(
        !seen
            .iter()
            .any(|(_, reason)| matches!(reason, Reason::ExpertsToRam | Reason::ExpertsToGpu)),
        "{seen:?}"
    );
}

fn drain(moves: &mut tokio::sync::broadcast::Receiver<Move>) -> Vec<(String, Reason)> {
    let mut seen = Vec::new();
    while let Ok(moved) = moves.try_recv() {
        seen.push((
            format!(
                "{} {}",
                moved.action.name(),
                moved.action.model().unwrap_or("-")
            ),
            moved.reason,
        ));
    }
    seen
}

#[tokio::test]
async fn idle_models_unload_only_when_the_controller_says_so_and_say_why() {
    let supervisor = start(0);
    let controller = ResidencyController::new(&supervisor, None);
    let mut moves = supervisor.moves();
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    // Mid-turn on it: the controller leaves it.
    let turn = supervisor.attach("a", "s/root");
    assert!(controller.tick().await.is_empty());
    assert_eq!(supervisor.loaded().len(), 1);
    drop(turn);
    assert_eq!(
        controller.tick().await,
        [Planned {
            action: Action::Unload { model: "a".into() },
            reason: Reason::Idle,
        }]
    );
    assert!(supervisor.loaded().is_empty());
    assert_eq!(
        drain(&mut moves),
        [
            ("load a".to_string(), Reason::Call),
            ("unload a".to_string(), Reason::Idle),
        ]
    );
}

#[tokio::test]
async fn the_running_controller_unloads_idle_models_on_its_own_loop() {
    let supervisor = start(0);
    let controller = ResidencyController::new(&supervisor, None);
    controller.start();
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !supervisor.loaded().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the controller unloads the idle model");
}

#[tokio::test]
async fn a_model_unloads_soon_after_the_last_session_using_it_ends() {
    let supervisor = start(1);
    let controller = ResidencyController::new(&supervisor, None);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    drop(supervisor.acquire("a", "t/root").await.unwrap());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    // Idle past `idle_unload_s`, but live sessions use it.
    assert!(controller.tick().await.is_empty());
    supervisor.end_session("s");
    assert!(controller.tick().await.is_empty());
    supervisor.end_session("t");
    assert_eq!(
        controller.tick().await,
        [Planned {
            action: Action::Unload { model: "a".into() },
            reason: Reason::Idle,
        }]
    );
    assert!(supervisor.loaded().is_empty());
}

#[tokio::test]
async fn a_call_after_its_session_ended_does_not_keep_a_model_loaded() {
    let supervisor = start(1);
    let controller = ResidencyController::new(&supervisor, None);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    supervisor.end_session("s");
    // A turn still running when its session was archived or deleted takes another slot.
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        controller.tick().await,
        [Planned {
            action: Action::Unload { model: "a".into() },
            reason: Reason::Idle,
        }]
    );
    assert!(supervisor.loaded().is_empty());
}

#[tokio::test]
async fn a_resumed_session_keeps_its_model_loaded_again() {
    let supervisor = start(1);
    let controller = ResidencyController::new(&supervisor, None);
    supervisor.end_session("s");
    supervisor.resume_session("s");
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(controller.tick().await.is_empty());
}

#[tokio::test]
async fn a_caller_that_is_no_session_does_not_keep_a_model_loaded() {
    let supervisor = start(1);
    let controller = ResidencyController::new(&supervisor, None);
    drop(supervisor.acquire("a", "api/1").await.unwrap());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(controller.tick().await.len(), 1);
    assert!(supervisor.loaded().is_empty());
}

#[tokio::test]
async fn a_session_on_another_model_evicts_an_idle_resident() {
    // Room for one of the two models only, and no RAM to offload into.
    let supervisor = Supervisor::start(
        vec![model("a"), model("b")],
        settings(900),
        Runtimes::default(),
        &machine(8, 0),
        Arc::<FakeLauncher>::default(),
    );
    let _controller = ResidencyController::new(&supervisor, None);
    let mut moves = supervisor.moves();
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    drop(supervisor.acquire("b", "t/root").await.unwrap());
    let loaded: Vec<String> = supervisor
        .loaded()
        .into_iter()
        .map(|status| status.model_id)
        .collect();
    assert_eq!(loaded, ["b"]);
    assert!(drain(&mut moves).iter().any(|(what, _)| what == "unload a"));
}

#[tokio::test]
async fn settings_changes_restart_a_model_once_nobody_uses_it() {
    let supervisor = start(900);
    let controller = ResidencyController::new(&supervisor, None);
    let mut moves = supervisor.moves();
    let lease = supervisor.acquire("a", "s/root").await.unwrap();
    supervisor.set_model_settings(BTreeMap::from([(
        "a".to_string(),
        LocalModelSettings {
            slots: Some(4),
            ..LocalModelSettings::default()
        },
    )]));
    assert!(supervisor.loaded()[0].stale);
    // In use: it stays.
    assert!(controller.tick().await.is_empty());
    drop(lease);
    assert_eq!(
        controller.tick().await,
        [Planned {
            action: Action::Unload { model: "a".into() },
            reason: Reason::Config,
        }]
    );
    assert!(supervisor.loaded().is_empty());
    assert!(drain(&mut moves).contains(&("unload a".to_string(), Reason::Config)));
}

#[tokio::test]
async fn models_unload_goes_through_the_controller_and_refuses_a_model_in_use() {
    let supervisor = start(900);
    let controller = ResidencyController::new(&supervisor, None);
    let mut moves = supervisor.moves();
    let lease = supervisor.acquire("a", "s/root").await.unwrap();
    let error = controller.unload("a").await.unwrap_err();
    assert!(error.contains("in use"), "{error}");
    drop(lease);
    controller.unload("a").await.unwrap();
    assert!(drain(&mut moves).contains(&("unload a".to_string(), Reason::Request)));
}

/// Reads the machine as the test sets it.
#[derive(Debug)]
struct Probe(std::sync::Mutex<Hardware>);

impl MemoryProbe for Probe {
    fn read(&self) -> Option<Hardware> {
        Some(self.0.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn the_budget_is_refreshed_from_live_readings() {
    let supervisor = start(900);
    let probe = Arc::new(Probe(std::sync::Mutex::new(machine(10, 0))));
    let controller = ResidencyController::new(
        &supervisor,
        Some(Arc::clone(&probe) as Arc<dyn MemoryProbe>),
    );
    let mut moves = supervisor.moves();
    // Nothing changed.
    assert!(!controller.refresh_budget().await);
    // Another program took 7 GiB of the GPU: a 4 GiB model no longer fits.
    *probe.0.lock().unwrap() = machine(3, 0);
    assert!(controller.refresh_budget().await);
    assert_eq!(supervisor.budget().vram_bytes, 3 * GIB);
    let error = supervisor.acquire("a", "s/root").await.unwrap_err();
    assert!(error.contains("not enough memory"), "{error}");
    // It gave the memory back.
    *probe.0.lock().unwrap() = machine(10, 0);
    assert!(controller.refresh_budget().await);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    assert_eq!(
        drain(&mut moves),
        [
            ("set_budget -".to_string(), Reason::Budget),
            ("set_budget -".to_string(), Reason::Budget),
            ("load a".to_string(), Reason::Call),
        ]
    );
}

/// Reads the machine while a model is leaving it: the reading starts a load, so the memory it
/// sees is neither free nor held by a loaded model.
#[derive(Debug)]
struct ReadDuringALoad {
    started: std::sync::mpsc::Sender<()>,
    loading: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    seen: Hardware,
}

impl MemoryProbe for ReadDuringALoad {
    fn read(&self) -> Option<Hardware> {
        self.started.send(()).ok()?;
        self.loading.lock().unwrap().recv().ok()?;
        Some(self.seen.clone())
    }
}

/// The log of 24 December: 8,688 MiB read as free while the old server still held its share, and
/// the load right after it was planned on that.
#[tokio::test]
async fn a_reading_taken_while_a_model_moves_is_not_used() {
    let supervisor = start(900);
    let (started, has_started) = std::sync::mpsc::channel();
    let (loaded, loading) = std::sync::mpsc::channel();
    let probe = ReadDuringALoad {
        started,
        loading: std::sync::Mutex::new(loading),
        seen: machine(3, 0),
    };
    let controller = ResidencyController::new(&supervisor, Some(Arc::new(probe)));
    let reading = tokio::spawn(async move { controller.read_budget().await });
    tokio::task::spawn_blocking(move || has_started.recv())
        .await
        .unwrap()
        .unwrap();
    let before = supervisor.budget();
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    loaded.send(()).unwrap();
    // Dropped, so the controller reads again on its next look.
    assert_eq!(reading.await.unwrap(), None);
    assert_eq!(supervisor.budget(), before);
}
