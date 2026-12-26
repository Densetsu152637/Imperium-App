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
fn logged_model() -> LocalModel {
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
fn logged_card(vram_mib: u64) -> Hardware {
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
        &logged_card(13_110),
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
