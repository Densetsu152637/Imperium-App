use imperium_api::LocalModels;
use imperium_config::ContextLimit;
use imperium_local::elastic::PoolSample;
use imperium_local::planner::Budget;
use imperium_local::residency::{Action, Reason};
use imperium_local::scan::Format;
use imperium_local::supervisor::{Runtimes, SwapDirection};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::helpers::*;

#[tokio::test]
async fn an_idle_pool_is_measured_and_shrinks_between_calls_but_never_under_one() {
    let (supervisor, log) = start_auto(64);
    // A call too big for the 16k pool: the model starts with 32k.
    let lease = supervisor
        .acquire_with("a", "s/root", small(20_000))
        .await
        .unwrap();
    assert!(log.args("a").contains("--ctx-size 32768 "));
    // A shrink asks nothing of a model in use: it is refused and nothing is held back.
    let shrink = |tokens| Action::ResizePool {
        model: "a".into(),
        tokens,
    };
    assert!(
        supervisor
            .execute(shrink(16_384), Reason::Shrink)
            .await
            .is_err()
    );
    assert_eq!(log.launches("a"), 1);
    drop(lease);
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Idle now; the sample says how full the server reports the pool, and its starting pool.
    log.cached_tokens.store(3_277, Ordering::SeqCst);
    let samples = supervisor.pool_samples().await;
    assert_eq!(samples.len(), 1, "{samples:?}");
    let sample = &samples[0];
    assert_eq!((sample.pool_tokens, sample.floor), (32_768, 16_384));
    assert!(sample.idle && !sample.squeezed);
    assert!((sample.fill - 0.1).abs() < 1e-3, "{}", sample.fill);
    // The shrink restarts it (nothing was running) and loads it again at once with the smaller
    // pool: a resize never leaves the model unloaded.
    let mut swaps = supervisor.swap_events();
    supervisor
        .execute(shrink(16_384), Reason::Shrink)
        .await
        .unwrap();
    let event = tokio::time::timeout(Duration::from_secs(5), swaps.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (event.direction, event.reason),
        (SwapDirection::Out, "shrink")
    );
    assert_eq!(log.launches("a"), 2);
    assert!(log.args("a").contains("--ctx-size 16384 "));
    let loaded = supervisor.loaded();
    assert_eq!(loaded.len(), 1, "{loaded:?}");
    assert_eq!(loaded[0].pool_tokens, 16_384);
    // The reload is not use: the idle unload still runs from the last real call.
    assert!(
        loaded[0]
            .idle_for
            .is_some_and(|idle| idle >= Duration::from_millis(200)),
        "{loaded:?}"
    );
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    assert_eq!(log.launches("a"), 2, "the next call finds it loaded");
}

#[tokio::test]
async fn a_shrink_is_refused_while_an_agent_is_mid_turn_between_its_calls() {
    let (supervisor, log) = start_auto(64);
    drop(
        supervisor
            .acquire_with("a", "s/root", small(20_000))
            .await
            .unwrap(),
    );
    assert!(log.args("a").contains("--ctx-size 32768 "));
    // The agent's turn goes on between its calls: it claims the model.
    let turn = supervisor.attach("a", "s/root");
    let shrink = Action::ResizePool {
        model: "a".into(),
        tokens: 16_384,
    };
    assert!(
        supervisor
            .execute(shrink.clone(), Reason::Shrink)
            .await
            .is_err()
    );
    let a = supervisor.loaded()[0].clone();
    assert!(!a.stale && a.pool_tokens == 32_768, "{a:?}");
    assert_eq!(log.launches("a"), 1);
    let samples = supervisor.pool_samples().await;
    assert!(!samples[0].idle, "a claimed model is not idle");
    // The turn ends: the shrink goes ahead.
    drop(turn);
    supervisor.execute(shrink, Reason::Shrink).await.unwrap();
    assert_eq!(supervisor.loaded()[0].pool_tokens, 16_384);
}

// Paused: the 600 ms and 500 ms below are the only time that passes, however long the reload
// takes on a loaded machine.
#[tokio::test(start_paused = true)]
async fn a_shrink_does_not_put_off_the_idle_unload() {
    let (supervisor, log) = start_auto(64);
    drop(
        supervisor
            .acquire_with("a", "s/root", small(20_000))
            .await
            .unwrap(),
    );
    // Last used now; shrunk (and loaded again) 600 ms later.
    tokio::time::sleep(Duration::from_millis(600)).await;
    supervisor
        .execute(
            Action::ResizePool {
                model: "a".into(),
                tokens: 16_384,
            },
            Reason::Shrink,
        )
        .await
        .unwrap();
    assert_eq!(log.launches("a"), 2);
    // An idle unload after 1 s of disuse: not yet...
    supervisor.unload_idle_now(Duration::from_secs(1)).await;
    assert_eq!(supervisor.loaded().len(), 1);
    // ...but 1 s after the last call, not 1 s after the reload.
    tokio::time::sleep(Duration::from_millis(500)).await;
    supervisor.unload_idle_now(Duration::from_secs(1)).await;
    assert!(supervisor.loaded().is_empty());
}

#[tokio::test]
async fn a_shrink_while_another_model_loads_is_refused_and_holds_no_call_back() {
    let mut settings = settings();
    settings.context = ContextLimit::Auto;
    settings.max_output_tokens = 1000;
    let models = ["a", "b"]
        .map(|id| {
            let mut model = model(id, Format::Gguf);
            model.size_bytes = GIB;
            model.info.context_length = Some(262_144);
            model
        })
        .into_iter()
        .collect();
    let (supervisor, log) = start_with(models, settings, 64, Runtimes::default());
    drop(
        supervisor
            .acquire_with("a", "s/root", small(20_000))
            .await
            .unwrap(),
    );
    assert!(log.args("a").contains("--ctx-size 32768 "));
    // "b" takes a while to load, holding loads and unloads meanwhile.
    log.launch_ms.store(400, Ordering::SeqCst);
    let loading = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("b", "t/root").await })
    };
    while log.launches("b") == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let shrink = Action::ResizePool {
        model: "a".into(),
        tokens: 16_384,
    };
    assert!(supervisor.execute(shrink, Reason::Shrink).await.is_err());
    // Nothing was flagged: a call for "a" is served at once by its running server, not held
    // behind the load of "b".
    let a = supervisor
        .loaded()
        .into_iter()
        .find(|m| m.model_id == "a")
        .unwrap();
    assert!(!a.stale && a.pool_tokens == 32_768, "{a:?}");
    let lease = tokio::time::timeout(
        Duration::from_millis(200),
        supervisor.acquire("a", "s/root"),
    )
    .await
    .expect("not held behind the other model's load")
    .unwrap();
    assert_eq!(log.launches("a"), 1);
    drop(lease);
    drop(loading.await.unwrap().unwrap());
}

#[tokio::test]
async fn a_squeezed_pool_counts_only_the_room_beside_the_loaded_models() {
    // As in `a_second_model_keeps_its_layers_on_the_gpu_with_a_smaller_pool`: the small model
    // is loaded with its pool cut beside the busy 4B model.
    let mut small_model = qwen3_4b();
    small_model.id = "small".into();
    small_model.path = PathBuf::from("small.gguf");
    small_model.size_bytes = GIB;
    let mut both = settings();
    both.context = ContextLimit::Auto;
    both.cache_type = "q4_0".into();
    both.max_output_tokens = 1000;
    let (supervisor, _) = half_used_16gb_card(vec![qwen3_4b(), small_model], both);
    let busy = supervisor
        .acquire_with("qwen3-4b", "s/root", small(60_000))
        .await
        .unwrap();
    let lease = tokio::time::timeout(
        Duration::from_secs(5),
        supervisor.acquire_with("small", "t/root", small(60_000)),
    )
    .await
    .expect("it loads beside the busy model")
    .unwrap();
    let small_sample = |samples: &[PoolSample]| {
        samples
            .iter()
            .find(|sample| sample.model == "small")
            .map(|sample| (sample.squeezed, sample.room))
    };
    let (squeezed, room) = small_sample(&supervisor.pool_samples().await).unwrap();
    assert!(squeezed);
    assert!(room.is_some(), "it fits beside the 4B model as it is");
    // Memory got tight: the small model would not fit beside the 4B model now. Its room is
    // not what it would get on the whole budget (with the 4B model swapped out), so a grow-back
    // is never planned against memory another model holds.
    let qwen = supervisor
        .loaded()
        .into_iter()
        .find(|m| m.model_id == "qwen3-4b")
        .unwrap();
    supervisor.set_budget(
        Budget {
            vram_bytes: qwen.vram_bytes + GIB / 4,
            ram_bytes: qwen.ram_bytes,
            unified: false,
        },
        Reason::Budget,
    );
    assert_eq!(
        small_sample(&supervisor.pool_samples().await),
        Some((true, None))
    );
    drop((busy, lease));
}

#[tokio::test]
async fn a_slot_wait_says_how_many_slots_are_in_use() {
    let mut settings = settings();
    settings.slots = Some(1);
    let (supervisor, _) = start_with(
        vec![model("a", Format::Gguf)],
        settings,
        64,
        Runtimes::default(),
    );
    assert_eq!(supervisor.slots_in_use("a"), None, "not loaded yet");
    let first = supervisor.acquire("a", "s/root").await.unwrap();
    assert_eq!(supervisor.slots_in_use("a"), Some(1));
    let second = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "t/root").await })
    };
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(!second.is_finished());
    assert_eq!(
        supervisor.wait_reason("t/root"),
        Some(imperium_api::LocalWait::Slot)
    );
    assert_eq!(supervisor.slots_in_use("a"), Some(1));
    drop(first);
    drop(second.await.unwrap().unwrap());
    assert_eq!(supervisor.slots_in_use("a"), Some(0));
}
