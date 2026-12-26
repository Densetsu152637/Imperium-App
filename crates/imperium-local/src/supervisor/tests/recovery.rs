//! Device loss and bounded crash recovery, with no running model or GPU.

use super::super::recovery_store::fixture::private_data;
use super::*;

async fn retire(supervisor: &Supervisor) {
    supervisor
        .execute(Action::Unload { model: "a".into() }, Reason::Crashed)
        .await
        .unwrap();
}

async fn expect_paused(supervisor: &Supervisor, cause: &str) {
    for _ in 0..8 {
        let error = supervisor.acquire("a", "session/agent").await.unwrap_err();
        assert!(error.contains(cause), "{error}");
        assert!(error.contains("imperium models test"), "{error}");
    }
    assert_eq!(supervisor.availability("a"), Availability::Unavailable);
}

#[tokio::test(start_paused = true)]
async fn an_exit_reporting_device_loss_pauses_a_gguf_and_a_vllm_model() {
    for format in [Format::Gguf, Format::Safetensors] {
        let launcher = Arc::new(FakeLauncher::default());
        let supervisor = Supervisor::start(
            vec![LocalModel {
                format,
                ..model("a", 3)
            }],
            settings(),
            Runtimes {
                vllm_available: true,
                ..Runtimes::default()
            },
            &hardware(),
            launcher.clone(),
        );
        drop(supervisor.acquire("a", "session/agent").await.unwrap());
        *lock(&launcher.exit_reason) = Some("backend failed: VK_ERROR_DEVICE_LOST".into());
        retire(&supervisor).await;
        tokio::time::advance(Duration::from_secs(3600)).await;
        expect_paused(&supervisor, "graphics device loss").await;
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn device_loss_while_starting_prevents_the_quick_restart() {
    let launcher = Arc::new(FakeLauncher::default());
    *lock(&launcher.start_error) = Some("DXGI_ERROR_DEVICE_REMOVED".into());
    let supervisor = supervisor(launcher.clone());

    expect_paused(&supervisor, "graphics device loss").await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);

    let automatic = supervisor
        .execute(Action::Load { model: "a".into() }, Reason::Request)
        .await
        .unwrap_err();
    assert!(automatic.contains("graphics device loss"));
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);

    *lock(&launcher.start_error) = None;
    drop(
        supervisor
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert!(supervisor.recovery_problem("a").is_none());
    drop(supervisor.acquire("a", "session/agent").await.unwrap());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn an_inference_error_pauses_only_the_server_generation_that_reported_it() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(launcher.clone());
    let lease = supervisor.acquire("a", "session/agent").await.unwrap();
    let report = lease.failure_reporter.clone().unwrap();
    assert!(report("ordinary temporary overload").is_none());
    let reason = report("Device was lost. Extra server diagnostics.").unwrap();
    assert!(reason.contains("graphics device loss"));
    assert!(!reason.contains("Extra server diagnostics"));
    drop(lease);

    expect_paused(&supervisor, "graphics device loss").await;
    retire(&supervisor).await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
    drop(
        supervisor
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert!(report("device lost").is_none());
    assert!(supervisor.recovery_problem("a").is_none());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn a_buffered_device_error_pauses_the_most_recent_retired_generation() {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = supervisor(launcher.clone());
    let lease = supervisor.acquire("a", "session/agent").await.unwrap();
    let report = lease.failure_reporter.as_ref().unwrap();
    *lock(&launcher.exit_reason) = Some("the process exited without a diagnosis".into());
    retire(&supervisor).await;
    assert!(supervisor.loaded().is_empty());
    assert!(supervisor.recovery_problem("a").is_none());

    let mut moves = supervisor.moves();
    let reason = report("VK_ERROR_DEVICE_LOST").unwrap();
    assert!(reason.contains("graphics device loss"));
    let moved = moves.try_recv().unwrap();
    assert_eq!(moved.action, Action::Pause { model: "a".into() });
    assert_eq!(moved.reason, Reason::Crashed);
    drop(lease);

    expect_paused(&supervisor, "graphics device loss").await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn only_a_short_burst_of_gpu_crashes_pauses_automatic_loading() {
    for (use_gpu, delay, paused) in [(true, 0, true), (true, 31, false), (false, 0, false)] {
        let launcher = Arc::new(FakeLauncher::default());
        let mut hardware = hardware();
        if !use_gpu {
            hardware.gpus.clear();
            hardware.ram_available_bytes = 16 * GIB;
        }
        let supervisor = Supervisor::start(
            vec![model("a", 3)],
            settings(),
            Runtimes::default(),
            &hardware,
            launcher.clone(),
        );
        for _ in 0..3 {
            drop(supervisor.acquire("a", "session/agent").await.unwrap());
            *lock(&launcher.exit_reason) = Some("the process exited without a diagnosis".into());
            retire(&supervisor).await;
            *lock(&launcher.exit_reason) = None;
            tokio::time::advance(Duration::from_secs(delay)).await;
        }
        if paused {
            expect_paused(&supervisor, "three times within one minute").await;
            assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
        } else {
            drop(supervisor.acquire("a", "session/agent").await.unwrap());
            assert_eq!(launcher.launches.load(Ordering::SeqCst), 4);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn repeated_unexplained_startup_exits_count_each_gpu_launch() {
    let launcher = Arc::new(FakeLauncher::default());
    launcher.unexplained_start.store(true, Ordering::SeqCst);
    let supervisor = supervisor(launcher.clone());

    let first = supervisor.acquire("a", "session/agent").await.unwrap_err();
    assert!(first.contains("before it was ready"), "{first}");
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 2);

    expect_paused(&supervisor, "three times within one minute").await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);

    launcher.unexplained_start.store(false, Ordering::SeqCst);
    drop(
        supervisor
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 4);
}

#[tokio::test(start_paused = true)]
async fn ordinary_launcher_errors_and_cpu_startup_exits_keep_trying() {
    for use_gpu in [true, false] {
        let launcher = Arc::new(FakeLauncher::default());
        let mut hardware = hardware();
        if use_gpu {
            launcher.fail_all.store(true, Ordering::SeqCst);
        } else {
            hardware.gpus.clear();
            hardware.ram_available_bytes = 16 * GIB;
            launcher.unexplained_start.store(true, Ordering::SeqCst);
        }
        let supervisor = Supervisor::start(
            vec![model("a", 3)],
            settings(),
            Runtimes::default(),
            &hardware,
            launcher.clone(),
        );
        for _ in 0..3 {
            assert!(supervisor.acquire("a", "session/agent").await.is_err());
        }
        assert_eq!(launcher.launches.load(Ordering::SeqCst), 6);
        assert!(supervisor.recovery_problem("a").is_none());
    }
}

#[tokio::test(start_paused = true)]
async fn accepted_loss_observations_and_crash_bursts_survive_supervisor_restart() {
    for source in ["startup", "process", "buffered", "burst"] {
        let data = private_data();
        let launcher = Arc::new(FakeLauncher::default());
        let first = supervisor(launcher.clone());
        first.use_recovery_store(data.path());
        match source {
            "startup" => {
                *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
                assert!(first.acquire("a", "agent").await.is_err());
            }
            "process" | "buffered" => {
                let lease = first.acquire("a", "agent").await.unwrap();
                *lock(&launcher.exit_reason) = if source == "process" {
                    Some("VK_ERROR_DEVICE_LOST".into())
                } else {
                    Some("exit status 1".into())
                };
                retire(&first).await;
                if source == "buffered" {
                    let report = lease.failure_reporter.as_ref().unwrap();
                    assert!(report("VK_ERROR_DEVICE_LOST").is_some());
                }
            }
            "burst" => {
                launcher.unexplained_start.store(true, Ordering::SeqCst);
                for _ in 0..2 {
                    assert!(first.acquire("a", "agent").await.is_err());
                }
            }
            _ => unreachable!(),
        }
        assert!(first.recovery_problem("a").is_some(), "{source}");
        first.finish_recovery_writes().await;
        drop(first);

        let resumed = Arc::new(FakeLauncher::default());
        let restarted = supervisor(resumed.clone());
        restarted.use_recovery_store(data.path());
        let refused = restarted.acquire("a", "another/agent").await.unwrap_err();
        assert!(refused.contains("paused"), "{source}: {refused}");
        assert_eq!(resumed.launches.load(Ordering::SeqCst), 0, "{source}");
        drop(restarted.acquire("b", "another/agent").await.unwrap());
        assert_eq!(resumed.launches.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn a_successful_user_test_clears_only_its_durable_pause() {
    let data = private_data();
    let launcher = Arc::new(FakeLauncher::default());
    let first = supervisor(launcher.clone());
    first.use_recovery_store(data.path());
    *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
    for id in ["a", "b"] {
        assert!(first.acquire(id, "agent").await.is_err());
    }
    first.finish_recovery_writes().await;
    drop(first);

    let restarted = supervisor(Arc::new(FakeLauncher::default()));
    restarted.use_recovery_store(data.path());
    assert!(restarted.recovery_problem("a").is_some());
    assert!(restarted.recovery_problem("b").is_some());
    drop(
        restarted
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    drop(restarted);

    let verified = supervisor(Arc::new(FakeLauncher::default()));
    verified.use_recovery_store(data.path());
    assert!(verified.recovery_problem("a").is_none());
    assert!(verified.recovery_problem("b").is_some());
}

/// The journal holds the pause, but a folder in its place makes it unusable.
fn block_journal(data: &std::path::Path) -> impl FnOnce() + use<> {
    let journal = data.join(GPU_RECOVERY_DIR).join("paused.json");
    let preserved = journal.with_extension("saved");
    std::fs::rename(&journal, &preserved).unwrap();
    std::fs::create_dir(&journal).unwrap();
    move || {
        std::fs::remove_dir(&journal).unwrap();
        std::fs::rename(preserved, &journal).unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn a_tested_model_loads_when_the_journal_cannot_record_it() {
    let data = private_data();
    let launcher = Arc::new(FakeLauncher::default());
    let runtime = supervisor(launcher.clone());
    runtime.use_recovery_store(data.path());
    *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
    assert!(runtime.acquire("a", "agent").await.is_err());
    *lock(&launcher.start_error) = None;
    runtime.flush_recovery_writes().await;

    let restore = block_journal(data.path());
    drop(
        runtime
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert!(runtime.recovery_problem("a").is_none());
    drop(runtime.acquire("a", "agent").await.unwrap());
    assert_eq!(launcher.running.load(Ordering::SeqCst), 1);

    // What the journal still says pauses the model after a restart; it never fails open.
    restore();
    drop(runtime);
    let restarted = supervisor(Arc::new(FakeLauncher::default()));
    restarted.use_recovery_store(data.path());
    assert!(restarted.recovery_problem("a").is_some());
}

/// Loads, pauses after a lost device without loading again, says the pause is not saved, and
/// loads after the user's test.
async fn expect_a_pause_for_this_run(data: &std::path::Path) {
    let launcher = Arc::new(FakeLauncher::default());
    let runtime = supervisor(launcher.clone());
    runtime.use_recovery_store(data);
    let lease = runtime.acquire("a", "agent").await.unwrap();
    assert!(runtime.recovery_problem("a").is_none());
    let report = lease.failure_reporter.as_ref().unwrap();
    assert!(report("VK_ERROR_DEVICE_LOST").is_some());
    drop(lease);
    retire(&runtime).await;

    let launched = launcher.launches.load(Ordering::SeqCst);
    expect_paused(&runtime, "may end when the daemon restarts").await;
    assert_eq!(launcher.launches.load(Ordering::SeqCst), launched);
    drop(
        runtime
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    drop(runtime.acquire("a", "agent").await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn an_unreadable_journal_keeps_pauses_in_memory() {
    let data = private_data();
    let journal = prepare_gpu_recovery_dir(data.path())
        .unwrap()
        .join("paused.json");
    std::fs::write(&journal, "{").unwrap();
    expect_a_pause_for_this_run(data.path()).await;
    assert_eq!(std::fs::read_to_string(&journal).unwrap(), "{");
}

#[cfg(windows)]
#[tokio::test(start_paused = true)]
async fn a_folder_another_account_can_change_keeps_pauses_in_memory() {
    use super::super::recovery_store::fixture::{MODIFY, OTHER_ACCOUNT, grant};

    let above = private_data();
    grant(above.path(), OTHER_ACCOUNT, MODIFY);
    let data = above.path().join("data");
    std::fs::create_dir(&data).unwrap();
    expect_a_pause_for_this_run(&data).await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_pause_write_still_blocks_the_live_supervisor() {
    let data = private_data();
    let launcher = Arc::new(FakeLauncher::default());
    let runtime = supervisor(launcher.clone());
    runtime.use_recovery_store(data.path());
    let journal = data.path().join(GPU_RECOVERY_DIR).join("paused.json");
    std::fs::create_dir(&journal).unwrap();

    *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
    assert!(runtime.acquire("a", "agent").await.is_err());
    runtime.flush_recovery_writes().await;
    let error = runtime.recovery_problem("a").unwrap();
    assert!(error.contains("could not be saved"), "{error}");
    *lock(&launcher.start_error) = None;
    assert!(runtime.acquire("a", "different/agent").await.is_err());
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_or_cancelled_user_test_keeps_the_durable_pause() {
    let data = private_data();
    let launcher = Arc::new(FakeLauncher::default());
    let runtime = supervisor(launcher.clone());
    runtime.use_recovery_store(data.path());
    *lock(&launcher.start_error) = Some("VK_ERROR_DEVICE_LOST".into());
    assert!(runtime.acquire("a", "agent").await.is_err());

    *lock(&launcher.start_error) = Some("ordinary start failure".into());
    assert!(
        runtime
            .acquire_for_test("a", LocalRequest::default())
            .await
            .is_err()
    );
    assert!(runtime.recovery_problem("a").is_some());

    *lock(&launcher.start_error) = None;
    let abandoned = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.acquire_for_test("a", LocalRequest::default()).await }
    });
    for _ in 0..32 {
        if launcher.launches.load(Ordering::SeqCst) == 3 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(launcher.launches.load(Ordering::SeqCst), 3);
    abandoned.abort();
    assert!(abandoned.await.unwrap_err().is_cancelled());
    runtime.finish_recovery_writes().await;
    drop(runtime);

    let restarted = supervisor(Arc::new(FakeLauncher::default()));
    restarted.use_recovery_store(data.path());
    assert!(restarted.recovery_problem("a").is_some());
}

#[tokio::test]
async fn a_stalled_pause_write_leaves_other_models_available_and_shutdown_drains_it() {
    use super::super::recovery::RecoveryPause;
    use super::super::recovery_store::SnapshotName;

    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    let (held, writing) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let mut held = Some(held);
    store.after_install = Some(Box::new(move |name, _| {
        if name == SnapshotName::Paused
            && let Some(held) = held.take()
        {
            let _ = held.send(());
            resume
                .recv_timeout(Duration::from_secs(8))
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    }));
    // Room for both fake models so the only possible wait is the held write.
    let runtime = Supervisor::start(
        vec![model("a", 3), model("b", 3)],
        settings(),
        Runtimes::default(),
        &hardware(),
        Arc::new(FakeLauncher::default()),
    );
    runtime.install_recovery_store(Ok(store));
    let failed = runtime.acquire("a", "first").await.unwrap();
    assert!(failed.failure_reporter.as_ref().unwrap()("VK_ERROR_DEVICE_LOST").is_some());
    tokio::time::timeout(Duration::from_secs(3), writing)
        .await
        .unwrap()
        .unwrap();
    assert!(runtime.recovery_problem("a").is_some());

    let healthy = tokio::time::timeout(Duration::from_secs(3), runtime.acquire("b", "other"))
        .await
        .expect("a healthy new model does not wait for a journal write")
        .unwrap();
    drop(healthy);

    let finishing = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.finish_recovery_writes().await }
    });
    tokio::task::yield_now().await;
    assert!(!finishing.is_finished());
    release.send(()).unwrap();
    finishing.await.unwrap();
    assert_eq!(
        RecoveryStore::open(data.path()).unwrap().records().get("a"),
        Some(&RecoveryPause::DeviceLost)
    );
}

#[tokio::test]
async fn a_stalled_recovery_clear_does_not_claim_the_swap_gate() {
    use super::super::recovery::RecoveryPause;
    use super::super::recovery_store::SnapshotName;

    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    store
        .pause("a".to_owned(), RecoveryPause::DeviceLost)
        .unwrap();
    let (held, writing) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel();
    let mut held = Some(held);
    store.after_install = Some(Box::new(move |name, records| {
        if name == SnapshotName::Paused
            && !records.contains_key("a")
            && let Some(held) = held.take()
        {
            let _ = held.send(());
            resume
                .recv_timeout(Duration::from_secs(8))
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    }));
    let runtime = Supervisor::start(
        vec![model("a", 3), model("b", 3)],
        settings(),
        Runtimes::default(),
        &hardware(),
        Arc::new(FakeLauncher::default()),
    );
    runtime.install_recovery_store(Ok(store));
    let tested = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move { runtime.acquire_for_test("a", LocalRequest::default()).await }
    });
    tokio::time::timeout(Duration::from_secs(3), writing)
        .await
        .unwrap()
        .unwrap();
    assert!(runtime.recovery_problem("a").is_some());
    assert!(runtime.loaded().is_empty());
    assert!(runtime.acquire("a", "another").await.is_err());
    assert!(
        runtime
            .acquire_for_test("a", LocalRequest::default())
            .await
            .is_err()
    );

    let healthy = tokio::time::timeout(Duration::from_secs(3), runtime.acquire("b", "other"))
        .await
        .expect("a healthy new model does not wait for another model's clear")
        .unwrap();
    release.send(()).unwrap();
    let recovered = tested.await.unwrap().unwrap();
    assert!(runtime.recovery_problem("a").is_none());
    assert_eq!(runtime.loaded().len(), 2);
    drop((healthy, recovered));
    runtime.finish_recovery_writes().await;
    assert!(
        RecoveryStore::open(data.path())
            .unwrap()
            .records()
            .is_empty()
    );
}

#[tokio::test]
async fn cancellation_or_backend_exit_before_intent_removal_keeps_the_pause() {
    use super::super::recovery::RecoveryPause;
    use super::super::recovery_store::Boundary;

    for abort in [true, false] {
        let data = private_data();
        let mut store = RecoveryStore::open(data.path()).unwrap();
        store.pause("a".into(), RecoveryPause::DeviceLost).unwrap();
        let (entered, prepared) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel();
        let mut entered = Some(entered);
        store.boundary = Some(Box::new(move |boundary| {
            if boundary == Boundary::BeforeClearRemoval
                && let Some(entered) = entered.take()
            {
                let _ = entered.send(());
                resume
                    .recv_timeout(Duration::from_secs(8))
                    .map_err(std::io::Error::other)?;
            }
            Ok(())
        }));

        let launcher = Arc::new(FakeLauncher::default());
        let runtime = supervisor(Arc::clone(&launcher));
        runtime.install_recovery_store(Ok(store));
        let tested = tokio::spawn({
            let runtime = Arc::clone(&runtime);
            async move { runtime.acquire_for_test("a", LocalRequest::default()).await }
        });
        tokio::time::timeout(Duration::from_secs(3), prepared)
            .await
            .unwrap()
            .unwrap();
        assert!(runtime.recovery_problem("a").is_some());
        if abort {
            tested.abort();
            assert!(tested.await.unwrap_err().is_cancelled());
            release.send(()).unwrap();
        } else {
            *lock(&launcher.exit_reason) = Some("synthetic backend exit".into());
            release.send(()).unwrap();
            let error = tested.await.unwrap().unwrap_err();
            assert!(
                error.contains("stopped while recovery was being verified"),
                "{error}"
            );
        }

        runtime.finish_recovery_writes().await;
        assert!(runtime.recovery_problem("a").is_some());
        assert_eq!(
            RecoveryStore::open(data.path()).unwrap().records().get("a"),
            Some(&RecoveryPause::DeviceLost),
        );
    }
}

#[tokio::test]
async fn a_replacement_validation_error_loads_the_model_and_the_pause_survives_restart() {
    use super::super::recovery::RecoveryPause;
    use super::super::recovery_store::{Boundary, SnapshotName};

    let data = private_data();
    let mut store = RecoveryStore::open(data.path()).unwrap();
    store.pause("a".into(), RecoveryPause::DeviceLost).unwrap();
    store.boundary = Some(Box::new(|boundary| {
        if boundary == Boundary::VerifyReplacement(SnapshotName::Paused) {
            return Err(std::io::Error::other(
                "synthetic post-replacement validation failure",
            ));
        }
        Ok(())
    }));

    let launcher = Arc::new(FakeLauncher::default());
    let runtime = supervisor(Arc::clone(&launcher));
    runtime.install_recovery_store(Ok(store));
    drop(
        runtime
            .acquire_for_test("a", LocalRequest::default())
            .await
            .unwrap(),
    );
    assert!(runtime.recovery_problem("a").is_none());
    assert_eq!(launcher.running.load(Ordering::SeqCst), 1);
    runtime.finish_recovery_writes().await;
    assert_eq!(
        RecoveryStore::open(data.path()).unwrap().records().get("a"),
        Some(&RecoveryPause::DeviceLost),
    );
}
