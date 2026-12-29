//! Loading, reuse, idle unloads and launch arguments.

use super::*;

#[tokio::test]
async fn a_measured_peak_raises_what_the_model_is_planned_with() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let calibration = Arc::new(Calibration::in_memory("test"));
    // Nothing is recorded before a calibration is set.
    assert_eq!(
        supervisor.record_measured_memory("a", Some(1), Some(1)),
        None
    );
    supervisor.set_calibration(Arc::clone(&calibration));
    let lease = supervisor.acquire("a", "holder").await.unwrap();
    let model = supervisor.model("a").unwrap();
    let before = supervisor.footprint(&model).required_bytes();
    let loaded = supervisor.loaded().remove(0);
    // The fixed memory (weights plus overhead) 20% over the static estimate, beside the
    // static KV cache, whichever lane the model runs in.
    let launch = ModelLaunch {
        pool_tokens: loaded.pool_tokens,
        ..supervisor.launch("a")
    };
    let plan = Footprint::of(&model, &launch);
    let peak = (plan.weights_bytes + plan.overhead_bytes) / 10 * 12 + plan.kv_bytes;
    let factor = supervisor
        .record_measured_memory("a", Some(peak), Some(peak))
        .expect("a load with memory planned is calibrated");
    assert!((1190..=1200).contains(&factor), "{factor}");
    assert!(supervisor.footprint(&model).required_bytes() > before);
    // Recorded again against the static plan, the factor stays where it was.
    let again = supervisor
        .record_measured_memory("a", Some(peak), Some(peak))
        .expect("calibrated again");
    assert_eq!(again, factor);
    // A reading that cannot be this model's is thrown away.
    assert_eq!(
        supervisor.record_measured_memory("a", Some(peak * 40), Some(peak * 40)),
        None
    );
    assert_eq!(supervisor.record_measured_memory("a", None, None), None);
    // A model that is not loaded has no peak to compare.
    assert_eq!(
        supervisor.record_measured_memory("b", Some(1), Some(1)),
        None
    );
    drop(lease);
}

#[tokio::test]
async fn loaded_models_are_reused_and_concurrent_requests_load_once() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(Arc::clone(&launcher));
    assert_eq!(supervisor.availability("a"), Availability::Fits);
    assert_eq!(supervisor.availability("huge"), Availability::Unavailable);
    assert_eq!(
        supervisor.availability("missing"),
        Availability::Unavailable
    );

    let (first, second) = tokio::join!(
        supervisor.acquire("a", "holder"),
        supervisor.acquire("a", "holder")
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first.base_url, "http://fake/a/v1");
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    // Both slots are taken, so it reports busy-but-usable; the other model does not fit
    // beside a model in use.
    assert_eq!(supervisor.availability("a"), Availability::Fits);
    assert_eq!(supervisor.availability("b"), Availability::Unavailable);
    drop(second);
    assert_eq!(supervisor.availability("a"), Availability::Loaded);
    // "b" waits for room instead of failing, and "a" is not swapped out while in use.
    let waiting = tokio::time::timeout(
        Duration::from_millis(100),
        supervisor.acquire("b", "holder"),
    )
    .await;
    assert!(waiting.is_err(), "b waits while a is in use");
    assert_eq!(supervisor.loaded()[0].model_id, "a");
    let error = supervisor.acquire("huge", "holder").await.unwrap_err();
    assert!(error.contains("not enough memory"), "{error}");
    drop(first);
    assert_eq!(supervisor.loaded()[0].slots_in_use, 0);
}

#[tokio::test]
async fn idle_models_make_room_and_unload_after_the_timeout() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(Arc::clone(&launcher));
    drop(supervisor.acquire("a", "holder").await.unwrap());
    // "a" is idle, so "b" may swap it out.
    assert!(matches!(
        supervisor.availability("b"),
        Availability::Swap { .. }
    ));
    let b = supervisor.acquire("b", "holder").await.unwrap();
    assert_eq!(launcher.running.load(Ordering::SeqCst), 1);
    assert_eq!(supervisor.loaded()[0].model_id, "b");
    supervisor.unload_idle_now(Duration::ZERO).await;
    assert_eq!(supervisor.loaded().len(), 1, "a model in use stays loaded");
    drop(b);
    supervisor.unload_idle_now(Duration::ZERO).await;
    assert!(supervisor.loaded().is_empty());
    assert_eq!(launcher.running.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_model_attached_to_a_turn_stays_loaded_between_its_calls() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(Arc::clone(&launcher));
    // Session A's turn on "a" is between calls: it holds no slot but is still attached, so
    // "a" is claimed.
    let attached = supervisor.attach("a", "session-a/root");
    drop(supervisor.acquire("a", "session-a/root").await.unwrap());
    assert_eq!(supervisor.loaded()[0].slots_in_use, 0);
    // "b" is not refused: it waits for A's turn (up to `min_residency_s`), and "a" is not
    // swapped out for it meanwhile.
    let b = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("b", "session-b/root").await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!b.is_finished(), "b waits while a's turn is attached");
    assert_eq!(
        supervisor.loaded()[0].model_id,
        "a",
        "an attached model stays loaded"
    );
    // A's turn ends, so "a" is free and "b" swaps it out.
    drop(attached);
    let b = b.await.unwrap().unwrap();
    assert_eq!(b.base_url, "http://fake/b/v1");
    assert_eq!(launcher.running.load(Ordering::SeqCst), 1);
    assert_eq!(supervisor.loaded()[0].model_id, "b");
}

#[tokio::test]
async fn the_queue_wait_leaves_out_loading() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(launcher);
    let first = supervisor.acquire("a", "first").await.unwrap();
    assert_eq!(
        first.waited,
        Duration::ZERO,
        "a load is not a wait for a slot"
    );
    let second = supervisor.acquire("a", "second").await.unwrap();
    let waiter = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("a", "third").await.unwrap().waited })
    };
    while supervisor.loaded()[0].queued == 0 {
        tokio::task::yield_now().await;
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    drop(first);
    assert!(waiter.await.unwrap() >= Duration::from_millis(20));
    drop(second);
}

#[tokio::test]
async fn status_reports_idle_countdown_and_unload_spares_models_in_use() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(Arc::clone(&launcher));
    let lease = supervisor.acquire("a", "session-a/root").await.unwrap();
    let status = &supervisor.loaded()[0];
    assert_eq!(status.runtime, "llamacpp");
    assert_eq!(status.slots_in_use, 1);
    assert_eq!((status.idle_for, status.unload_in), (None, None));
    assert_eq!(status.pid, None);
    assert_eq!(
        supervisor.unload("a").await,
        Err(UnloadError::InUse("a".into(), 1))
    );
    drop(lease);
    // An agent mid-turn on it, between its calls, keeps it too.
    let attached = supervisor.attach("a", "session-a/root");
    let status = &supervisor.loaded()[0];
    assert!(status.claimed);
    assert_eq!(status.idle_for, None);
    assert_eq!(
        supervisor.unload("a").await,
        Err(UnloadError::Claimed("a".into()))
    );
    drop(attached);
    let status = &supervisor.loaded()[0];
    assert!(!status.claimed);
    assert!(status.idle_for.is_some());
    assert!(status.unload_in.unwrap() <= Duration::from_secs(900));
    assert_eq!(supervisor.unload("a").await, Ok(()));
    assert_eq!(launcher.running.load(Ordering::SeqCst), 0);
    assert_eq!(
        supervisor.unload("a").await,
        Err(UnloadError::NotLoaded("a".into()))
    );
}

#[test]
fn launch_arguments_carry_the_plan() {
    let spec = LaunchSpec {
        estimate_bytes: 0,
        cpu_moe_layers: 0,
        draft: None,
        backend: Arc::new(LlamaCpp::default()),
        format: Format::Gguf,
        gpu_memory_utilization: 0.9,
        model_id: "m".into(),
        model_path: PathBuf::from("m.gguf"),
        mmproj: Some(PathBuf::from("proj.gguf")),
        context: 8192,
        pool_tokens: 16384,
        slots: 2,
        gpu_layers: u32::MAX,
        cpu_only: false,
        cache_type_k: "q8_0".into(),
        cache_type_v: "f16".into(),
        flash_attn: "on".into(),
        cache_ram_mb: 2048,
        slot_save_path: Some(PathBuf::from("slots")),
        extra_args: vec!["--n-cpu-moe".into(), "4".into()],
    };
    let args = spec.args().join(" ");
    assert!(
        args.contains("--n-gpu-layers 999 --cache-type-k q8_0"),
        "{args}"
    );
    assert!(!args.contains("--device"), "{args}");
    let lane = LaunchSpec {
        estimate_bytes: 0,
        gpu_layers: 0,
        cpu_only: true,
        ..spec.clone()
    };
    let lane_args = lane.args().join(" ");
    assert!(lane_args.contains("--n-gpu-layers 0"), "{lane_args}");
    assert!(lane_args.contains("--device none"), "{lane_args}");
    // The lane's projector stays off the GPU too; a GPU row's is offloaded as usual.
    assert!(
        lane_args.contains("--mmproj proj.gguf --no-mmproj-offload"),
        "{lane_args}"
    );
    assert!(!args.contains("--no-mmproj-offload"), "{args}");
    assert!(args.contains("--cache-type-k q8_0"), "{args}");
    assert!(args.contains("--cache-ram 2048"), "{args}");
    assert!(args.contains("--slot-save-path slots"), "{args}");
    assert!(args.ends_with("--mmproj proj.gguf --n-cpu-moe 4"), "{args}");
    let vllm = LaunchSpec {
        estimate_bytes: 0,
        backend: Arc::new(Vllm::default()),
        format: Format::Safetensors,
        model_path: PathBuf::from("/models/Qwen3-8B"),
        model_id: "Qwen3-8B".into(),
        gpu_memory_utilization: 0.456,
        extra_args: Vec::new(),
        ..spec
    };
    assert_eq!(
        vllm.args().join(" "),
        "serve /models/Qwen3-8B --host 127.0.0.1 --served-model-name Qwen3-8B \
         --max-model-len 8192 --max-num-seqs 2 --gpu-memory-utilization 0.46"
    );
}

/// A Ratio-style turn that only ever calls under its pool holders (`<agent>/p0`, `/p1`) keeps
/// its model claimed between calls, the whole turn through: another session's load waits for
/// it, and gets the room once the last pool holder is asleep.
#[tokio::test]
async fn a_turn_that_used_only_pool_holders_keeps_the_model_claimed() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(Arc::clone(&launcher));
    // Each pool holder is attached at its first call, and holds no slot between calls.
    let p0 = supervisor.attach("a", "session-a/root/p0");
    drop(supervisor.acquire("a", "session-a/root/p0").await.unwrap());
    let p1 = supervisor.attach("a", "session-a/root/p1");
    drop(supervisor.acquire("a", "session-a/root/p1").await.unwrap());
    assert_eq!(supervisor.loaded()[0].slots_in_use, 0);
    assert!(supervisor.loaded()[0].claimed, "the turn claims the model");
    let b = {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move { supervisor.acquire("b", "session-b/root").await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!b.is_finished(), "b waits for the turn");
    assert_eq!(supervisor.loaded()[0].model_id, "a");
    // One holder asleep is not enough while the other still works.
    let asleep0 = supervisor.waiting("a", "session-a/root/p0");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!b.is_finished(), "a holder still works");
    // Every holder asleep (the turn is idle): the model may be swapped for the other session.
    let asleep1 = supervisor.waiting("a", "session-a/root/p1");
    let b = b.await.unwrap().unwrap();
    assert_eq!(b.base_url, "http://fake/b/v1");
    drop((p0, p1, asleep0, asleep1));
}

#[tokio::test]
async fn a_model_reports_its_slots_before_and_after_loading() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(launcher);
    // Planned from the launch settings while it is not loaded; unknown models say nothing.
    assert_eq!(supervisor.slots("a"), Some(2));
    assert_eq!(supervisor.slots("nope"), None);
    drop(supervisor.acquire("a", "s/root").await.unwrap());
    assert_eq!(supervisor.slots("a"), Some(2));
}

#[test]
fn a_model_says_its_reply_cap_and_thinking_allowance_unless_they_are_off() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    assert_eq!(supervisor.reply_cap("a"), Some(8192));
    assert_eq!(supervisor.reply_cap("not installed"), None);
    assert_eq!(supervisor.thinking_allowance("a"), Some(4096));

    let off = Supervisor::start(
        vec![model("a", 6)],
        LlamaCppSettings {
            max_output_tokens: 0,
            max_thinking_tokens: 0,
            ..settings()
        },
        Runtimes::default(),
        &hardware(),
        Arc::new(FakeLauncher::default()),
    );
    assert_eq!(off.reply_cap("a"), None);
    assert_eq!(off.reply_reserve("a"), Some(8192), "still planned for");
    assert_eq!(off.thinking_allowance("a"), None);
}

#[tokio::test]
async fn inventory_counts_residents_including_recovery_but_excludes_the_model_itself() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let _lease = supervisor.acquire("a", "holder").await.unwrap();
    let inventory = supervisor.inventory();
    let loaded = inventory.rows().find(|row| row.model.id == "a").unwrap();
    assert!(loaded.status.is_some());
    assert_eq!(loaded.estimate, None);
    let waiting = inventory.rows().find(|row| row.model.id == "b").unwrap();
    assert_eq!(waiting.estimate, supervisor.estimate(waiting.model));
    assert!(
        waiting.estimate.is_some(),
        "fits after swapping the resident out"
    );

    // Give b room to split into RAM beside a. It fits entirely on the GPU only when
    // a's memory is also available. Recovery must keep a's allocation in the sum for b.
    supervisor.set_budget(
        Budget {
            vram_bytes: 10 * GIB,
            ram_bytes: 16 * GIB,
            unified: false,
        },
        Reason::Budget,
    );
    lock(&supervisor.state)
        .loaded
        .get_mut("a")
        .unwrap()
        .recovering = true;
    let recovering = supervisor.inventory();
    for row in recovering.rows() {
        assert!(row.status.is_none());
        assert_eq!(row.estimate, supervisor.estimate(row.model));
        if row.model.id == "b" {
            assert!(row.idle.unwrap().all_layers_on_gpu);
            assert!(!row.estimate.unwrap().0.all_layers_on_gpu);
        } else if row.model.id == "a" {
            assert!(row.estimate.unwrap().0.all_layers_on_gpu);
        }
    }
    lock(&supervisor.state)
        .loaded
        .get_mut("a")
        .unwrap()
        .recovering = false;
}
