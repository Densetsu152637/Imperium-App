//! The balanced pool of the 35B model of the log ([`super::logged_35b`]): its window stays at
//! 411,622 tokens while its pool starts at about 138,000 and moves only for one call that needs
//! more, or while nobody uses it.

use super::logged_35b::{free_vram, logged_card, logged_model};
use super::*;
use imperium_config::{ContextLimit, CpuMoeLayers, MoeContextPolicy};
use tokio::task::JoinHandle;

/// The window agents keep.
pub(super) const WINDOW: u32 = 411_622;
/// The reply cap every call reserves beside its prompt.
pub(super) const REPLY: u32 = 8_192;

fn global_settings() -> LlamaCppSettings {
    LlamaCppSettings {
        context: ContextLimit::Auto,
        initial_pool: ContextLimit::Auto,
        parallel: 1,
        slots: None,
        max_output_tokens: REPLY,
        ..settings()
    }
}

fn own(policy: MoeContextPolicy) -> LocalModelSettings {
    LocalModelSettings {
        cache_type_k: Some("q4_0".into()),
        cache_type_v: Some("q4_0".into()),
        moe_context_policy: Some(policy),
        ..LocalModelSettings::default()
    }
}

fn start_on(
    hardware: &Hardware,
    model: LocalModel,
    mut settings: LlamaCppSettings,
    own: LocalModelSettings,
) -> (Arc<Supervisor>, Arc<FakeLauncher>) {
    settings.models.insert("main".into(), own);
    start_all(hardware, vec![model], settings)
}

fn start_all(
    hardware: &Hardware,
    models: Vec<LocalModel>,
    settings: LlamaCppSettings,
) -> (Arc<Supervisor>, Arc<FakeLauncher>) {
    let launcher = Arc::new(FakeLauncher::default());
    let supervisor = Supervisor::start(
        models,
        settings,
        Runtimes {
            vllm_available: true,
            ..Runtimes::default()
        },
        hardware,
        Arc::clone(&launcher) as Arc<dyn Launcher>,
    );
    (supervisor, launcher)
}

/// The logged model on its card under `balanced`.
pub(super) fn balanced() -> (Arc<Supervisor>, Arc<FakeLauncher>) {
    start_on(
        &logged_card(13_110),
        logged_model(),
        global_settings(),
        own(MoeContextPolicy::Balanced),
    )
}

/// [`balanced`] with a second model, `small`, that takes about 5 GiB of the card. The balanced one
/// fits beside it with a pool of up to about 230,000 tokens.
pub(super) fn balanced_beside_small() -> (Arc<Supervisor>, Arc<FakeLauncher>) {
    let mut settings = global_settings();
    settings
        .models
        .insert("main".into(), own(MoeContextPolicy::Balanced));
    settings.models.insert(
        "small".into(),
        LocalModelSettings {
            context: Some(ContextLimit::Tokens(4_096)),
            pool_tokens: Some(4_096),
            ..LocalModelSettings::default()
        },
    );
    start_all(
        &logged_card(13_110),
        vec![logged_model(), model("small", 4)],
        settings,
    )
}

/// The ids of the loaded models, in order.
pub(super) fn loaded_ids(supervisor: &Supervisor) -> Vec<String> {
    let loaded = supervisor.loaded();
    loaded.into_iter().map(|model| model.model_id).collect()
}

/// The balanced model as it is loaded.
pub(super) fn main_model(supervisor: &Supervisor) -> Option<LoadedStatus> {
    let loaded = supervisor.loaded();
    loaded.into_iter().find(|model| model.model_id == "main")
}

/// A call that takes `tokens` of the pool, its reply included.
pub(super) fn needs(tokens: u32) -> LocalRequest {
    LocalRequest {
        prompt_tokens: Some(tokens - REPLY),
        ..LocalRequest::default()
    }
}

/// `holder`'s call of `tokens`, which runs for `seconds` once it has its lease; ends with the
/// pool it ran on and when it got it.
pub(super) fn run(
    supervisor: &Arc<Supervisor>,
    holder: &str,
    tokens: u32,
    seconds: u64,
) -> JoinHandle<(u32, tokio::time::Instant)> {
    let (supervisor, holder) = (Arc::clone(supervisor), holder.to_string());
    tokio::spawn(async move {
        let lease = supervisor
            .acquire_with("main", &holder, needs(tokens))
            .await
            .expect("no call fails");
        let ran = (pool(&supervisor), tokio::time::Instant::now());
        tokio::time::sleep(Duration::from_secs(seconds)).await;
        drop(lease);
        ran
    })
}

pub(super) fn pool(supervisor: &Supervisor) -> u32 {
    main_model(supervisor).expect("it is loaded").pool_tokens
}

pub(super) fn starts(launcher: &FakeLauncher) -> usize {
    launcher.launches.load(Ordering::SeqCst)
}

pub(super) async fn wait_s(seconds: u64) {
    tokio::time::sleep(Duration::from_secs(seconds)).await;
}

/// Loads the model for a small call and returns its starting pool.
pub(super) async fn load(supervisor: &Arc<Supervisor>) -> u32 {
    run(supervisor, "s/root", 40_000, 0).await.unwrap();
    pool(supervisor)
}

#[tokio::test(start_paused = true)]
async fn it_starts_with_a_working_pool_and_the_whole_window() {
    let (supervisor, launcher) = balanced();
    assert_eq!(supervisor.planned_context("main"), Some(u64::from(WINDOW)));
    assert!(supervisor.pool_grows("main"));
    let started = load(&supervisor).await;
    assert!((137_000..140_000).contains(&started), "{started}");
    let loaded = supervisor.loaded().remove(0);
    assert_eq!(
        (loaded.context, loaded.cpu_moe_layers),
        (WINDOW, 26),
        "15 of 41 expert layers on the GPU"
    );
    assert!(loaded.all_layers_on_gpu && !loaded.squeezed && !loaded.stale);
    assert_eq!(supervisor.planned_context("main"), Some(u64::from(WINDOW)));
    // Nothing that is only looked at again makes it stale.
    supervisor.mark_stale();
    assert!(!supervisor.loaded()[0].stale);
    assert!(supervisor.rebalance_gpu().await.is_empty());
    assert_eq!(starts(&launcher), 1);
}

/// Whatever leaves nothing to balance, or decides it, gives the launch `context` gives.
#[test]
fn a_model_with_nothing_to_balance_is_launched_as_before() {
    type Change =
        fn(&mut Hardware, &mut LocalModel, &mut LlamaCppSettings, &mut LocalModelSettings);
    let same: [(&str, Change); 11] = [
        ("dense", |_, model, _, _| {
            model.info.expert_layer_bytes.clear()
        }),
        ("fits whole", |_, model, _, _| {
            model.size_bytes = 4 * GIB;
            model.info.host_tensor_bytes = 0;
            model.info.context_length = Some(32_768);
            model.info.expert_layer_bytes = vec![3 * GIB / 41; 41];
        }),
        ("unified memory", |hardware, _, _, _| {
            hardware.unified_memory = true;
        }),
        ("two GPUs", |hardware, _, _, _| {
            hardware.gpus.push(hardware.gpus[0].clone());
        }),
        ("no GPU", |hardware, _, _, _| hardware.gpus.clear()),
        ("vLLM", |_, model, _, _| model.format = Format::Safetensors),
        ("pinned expert layers", |_, _, _, own| {
            own.cpu_moe_layers = Some(CpuMoeLayers::Layers(41));
        }),
        ("capped layers", |_, _, _, own| {
            own.max_gpu_layers = Some(20)
        }),
        ("a context", |_, _, _, own| {
            own.context = Some(ContextLimit::Tokens(200_000));
        }),
        ("a fixed pool", |_, _, _, own| {
            own.pool_tokens = Some(200_000)
        }),
        ("an initial pool", |_, _, settings, _| {
            settings.initial_pool = ContextLimit::Tokens(65_536);
        }),
    ];
    let launch = |change: Change, policy| {
        let (mut hardware, mut model) = (logged_card(13_110), logged_model());
        let (mut settings, mut own) = (global_settings(), own(policy));
        change(&mut hardware, &mut model, &mut settings, &mut own);
        let (supervisor, _) = start_on(&hardware, model, settings, own);
        assert!(!supervisor.pool_grows("main"));
        ModelLaunch {
            moe_context_policy: MoeContextPolicy::Context,
            ..supervisor.launch("main")
        }
    };
    for (name, change) in same {
        assert_eq!(
            launch(change, MoeContextPolicy::Balanced),
            launch(change, MoeContextPolicy::Context),
            "{name}"
        );
    }

    // The CPU lane and a tuning run too; an integrated GPU's carve-out is no second GPU.
    let (supervisor, _) = balanced();
    supervisor.begin_tuning_trial("main", None);
    assert!(!supervisor.pool_grows("main"));
    assert_eq!(supervisor.launch("main").pool_tokens, WINDOW);
    supervisor.end_tuning_trial("main");
    assert!(supervisor.pool_grows("main"));
    supervisor.set_cpu_pinned(HashMap::from([("main".to_string(), CpuLane::default())]));
    assert!(!supervisor.pool_grows("main"));
    let mut hardware = logged_card(13_110);
    hardware.gpus.push(Gpu {
        name: "integrated".into(),
        vendor: "amd".into(),
        vram_total_bytes: 512 * MIB,
        vram_free_bytes: 300 * MIB,
        driver: None,
    });
    let (supervisor, _) = start_on(
        &hardware,
        logged_model(),
        global_settings(),
        own(MoeContextPolicy::Balanced),
    );
    assert!(supervisor.pool_grows("main"));
}

/// Calls that arrive while the model loads do not make the new server stale (it would restart
/// under them), and are not lost to its size either.
#[tokio::test(start_paused = true)]
async fn a_burst_while_the_model_loads_starts_it_once() {
    let (supervisor, launcher) = balanced();
    let mut calls = vec![run(&supervisor, "s/a", 46_000, 10)];
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert!(supervisor.loaded().is_empty(), "still loading");
    for (holder, tokens) in [
        ("s/b", 60_000),
        ("s/c", 100_000),
        ("s/d", 30_000),
        ("s/e", 130_000),
    ] {
        calls.push(run(&supervisor, holder, tokens, 10));
    }
    wait_s(1).await;
    assert!(!supervisor.loaded()[0].stale);
    for call in calls {
        call.await.unwrap();
    }
    assert_eq!(starts(&launcher), 1);
}

/// Several agents together never restart it: they take turns.
#[tokio::test(start_paused = true)]
async fn five_agents_that_fit_one_by_one_share_the_pool() {
    let (supervisor, launcher) = balanced();
    let calls: Vec<_> = ["s/a", "s/b", "s/c", "s/d", "s/e"]
        .map(|holder| run(&supervisor, holder, 46_192, 20))
        .into();
    for call in calls {
        call.await.unwrap();
    }
    assert_eq!(starts(&launcher), 1);
    assert_eq!(supervisor.loaded()[0].context, WINDOW);
}

/// One call larger than the pool: the queue hands its places back, the running calls end, the
/// model restarts once, and every call runs.
#[tokio::test(start_paused = true)]
async fn an_oversized_call_restarts_it_once_whatever_waits() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    let running = [
        run(&supervisor, "s/a", 60_000, 20),
        run(&supervisor, "s/b", 60_000, 20),
    ];
    wait_s(1).await;
    let queued = ["s/c", "s/d", "s/e"].map(|holder| run(&supervisor, holder, 60_000, 5));
    wait_s(1).await;
    assert_eq!(supervisor.loaded()[0].queued, 3);
    let large = run(&supervisor, "s/large", 208_192, 5);
    wait_s(1).await;
    assert_eq!(
        supervisor.loaded()[0].queued,
        0,
        "nobody queues for a pool about to go"
    );
    assert_eq!(
        supervisor.wait_reason("s/c"),
        Some(LocalWait::GrowingPool),
        "and is told why it waits"
    );
    let (grown, _) = large.await.unwrap();
    assert!(
        grown >= 2 * started && grown < WINDOW,
        "{started} to {grown}"
    );
    for call in running {
        assert_eq!(call.await.unwrap().0, started, "it ended where it ran");
    }
    for call in queued {
        call.await.unwrap();
    }
    assert_eq!(starts(&launcher), 2);
    assert_eq!(
        supervisor.loaded()[0].context,
        WINDOW,
        "the window never moved"
    );
}

/// Beside a reply of 100 s the first attempt to drain fails. The others are let through before the
/// second, and the large call never runs on the pool it does not fit.
#[tokio::test(start_paused = true)]
async fn a_long_reply_gets_a_longer_drain_and_the_others_go_on_between() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    let begun = tokio::time::Instant::now();
    let long = run(&supervisor, "s/long", 60_000, 100);
    wait_s(1).await;
    let large = run(&supervisor, "s/large", 208_192, 5);
    wait_s(1).await;
    let small = run(&supervisor, "s/small", 20_000, 5);
    let (small_pool, at) = small.await.unwrap();
    assert_eq!(small_pool, started);
    let waited = at.duration_since(begun).as_secs();
    assert!(
        (30..47).contains(&waited),
        "in the release, not before: {waited}"
    );
    let (grown, at) = large.await.unwrap();
    assert!(grown >= 208_192, "{grown}");
    let waited = at.duration_since(begun).as_secs();
    assert!(
        (100..106).contains(&waited),
        "as soon as the reply ended: {waited}"
    );
    long.await.unwrap();
    assert_eq!(starts(&launcher), 2);
}

/// Behind a reply that outlasts every attempt the large call fails after its 600 s, with a message
/// that says nothing is lost; the reply and the others are not touched.
#[tokio::test(start_paused = true)]
async fn a_call_behind_an_endless_reply_fails_in_time_and_says_the_conversation_is_kept() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    let long = run(&supervisor, "s/long", 60_000, 700);
    wait_s(1).await;
    let error = supervisor
        .acquire_with("main", "s/large", needs(208_192))
        .await
        .unwrap_err();
    assert!(error.contains("waited 600 s"), "{error}");
    assert!(error.contains("The conversation is kept"), "{error}");
    // Its growth went with it.
    let (ran_on, _) = run(&supervisor, "s/small", 20_000, 1).await.unwrap();
    assert_eq!(ran_on, started);
    assert!(!long.is_finished());
    assert_eq!(long.await.unwrap().0, started);
    assert!(!supervisor.loaded()[0].stale);
    assert_eq!(starts(&launcher), 1);
}

/// A call that fits but never finds enough tokens free among a stream of small ones gets its turn
/// without a restart.
#[tokio::test(start_paused = true)]
async fn a_large_call_gets_its_turn_in_a_stream_of_small_ones() {
    let (supervisor, launcher) = balanced();
    load(&supervisor).await;
    let begun = tokio::time::Instant::now();
    let stream: Vec<_> = (0..3u64)
        .map(|n| {
            let supervisor = Arc::clone(&supervisor);
            tokio::spawn(async move {
                wait_s(4 * n).await;
                for _ in 0..20 {
                    run(&supervisor, &format!("t{n}/root"), 40_000, 12)
                        .await
                        .unwrap();
                }
            })
        })
        .collect();
    wait_s(10).await;
    let (_, at) = run(&supervisor, "s/large", 120_000, 5).await.unwrap();
    let waited = at.duration_since(begun).as_secs();
    assert!((60..90).contains(&waited), "{waited}");
    for calls in stream {
        calls.await.unwrap();
    }
    assert_eq!(starts(&launcher), 1);
}

/// The stall of 20 December (a root holds its call until its subagent answers, while a branch
/// that does not fit beside it waits), in both orders and past the branch's turn.
#[tokio::test(start_paused = true)]
async fn a_waiting_call_never_holds_back_the_one_the_running_call_waits_for() {
    // The branch fits the pool, or is larger than all of it.
    for (branch, launches) in [(60_000, 1), (208_192, 2)] {
        // Right behind the branch, after its first attempt, in its fair turn.
        for behind in [1, 31, 62] {
            let (supervisor, launcher) = balanced();
            load(&supervisor).await;
            let _turn = supervisor.attach("main", "s/root");
            let root = supervisor
                .acquire_with("main", "s/root", needs(100_000))
                .await
                .unwrap();
            let waiting = run(&supervisor, "s/root/p0", branch, 0);
            wait_s(behind).await;
            assert!(!waiting.is_finished());
            let subagent = tokio::time::timeout(
                Duration::from_secs(60),
                supervisor.acquire_with("main", "s/root/p1", needs(20_000)),
            )
            .await
            .expect("the subagent's call goes on")
            .unwrap();
            assert_eq!(starts(&launcher), 1);
            drop(subagent);
            drop(root);
            tokio::time::timeout(Duration::from_secs(60), waiting)
                .await
                .expect("then the branch")
                .unwrap();
            assert_eq!(starts(&launcher), launches, "{branch} after {behind} s");
        }
    }
}

fn failed_growths(moves: &mut broadcast::Receiver<Move>) -> usize {
    std::iter::from_fn(|| moves.try_recv().ok())
        .filter(|moved| !moved.ok && matches!(moved.action, Action::ResizePool { .. }))
        .count()
}

/// Another program holds the memory a larger pool needs: no restart, the window is the pool the
/// call can have, said once, and the whole window comes back with the memory.
#[tokio::test(start_paused = true)]
async fn without_the_memory_the_window_is_the_pool_until_there_is() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    let mut moves = supervisor.moves();
    free_vram(&supervisor, 8_192);
    for _ in 0..3 {
        let (ran_on, _) = run(&supervisor, "s/large", 208_192, 1).await.unwrap();
        assert_eq!(ran_on, started);
        assert_eq!(supervisor.planned_context("main"), Some(u64::from(started)));
        wait_s(61).await;
    }
    assert_eq!(starts(&launcher), 1);
    assert_eq!(failed_growths(&mut moves), 1, "said once");

    free_vram(&supervisor, 13_110);
    wait_s(61).await;
    assert_eq!(supervisor.planned_context("main"), Some(u64::from(WINDOW)));
    let (grown, _) = run(&supervisor, "s/large", 208_192, 1).await.unwrap();
    assert!(grown >= 208_192, "{grown}");
    assert_eq!(starts(&launcher), 2);
}

/// A larger pool that does not start: back to the one that ran, once, and the model is not called
/// unusable for it. It is tried again after an hour.
#[tokio::test(start_paused = true)]
async fn a_larger_pool_that_does_not_start_goes_back_to_the_one_that_ran() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    launcher.most_pool.store(started, Ordering::SeqCst);
    let (ran_on, _) = run(&supervisor, "s/large", 208_192, 1).await.unwrap();
    assert_eq!(ran_on, started);
    // The larger one twice (a quick failure is tried again), then the old one.
    assert_eq!(starts(&launcher), 4);
    assert_eq!(supervisor.planned_context("main"), Some(u64::from(started)));
    assert_eq!(supervisor.unusable_cause("main"), None);
    for _ in 0..5 {
        run(&supervisor, "s/large", 208_192, 1).await.unwrap();
        wait_s(120).await;
    }
    assert_eq!(starts(&launcher), 4, "no loop");

    launcher.most_pool.store(0, Ordering::SeqCst);
    wait_s(60 * 60).await;
    assert_eq!(supervisor.planned_context("main"), Some(u64::from(WINDOW)));
    let (grown, _) = run(&supervisor, "s/large", 208_192, 1).await.unwrap();
    assert!(grown >= 208_192, "{grown}");
    assert_eq!(starts(&launcher), 5);
}

/// The same on a cold load: it falls back to the starting pool. A model that starts with neither is
/// reported as before.
#[tokio::test(start_paused = true)]
async fn a_cold_load_falls_back_to_the_starting_pool_and_a_broken_model_is_still_told() {
    let (supervisor, launcher) = balanced();
    launcher.most_pool.store(140_000, Ordering::SeqCst);
    let (ran_on, _) = run(&supervisor, "s/large", 208_192, 1).await.unwrap();
    assert!((137_000..140_000).contains(&ran_on), "{ran_on}");
    assert_eq!(supervisor.unusable_cause("main"), None);

    let (supervisor, launcher) = balanced();
    launcher.most_pool.store(1, Ordering::SeqCst);
    for _ in 0..2 {
        let error = supervisor
            .acquire_with("main", "s/root", needs(40_000))
            .await
            .unwrap_err();
        assert!(error.contains("could not start"), "{error}");
    }
    assert!(supervisor.unusable_cause("main").is_some());
}

/// A long conversation loads it once at the size it needs. While that lives nothing shrinks the
/// pool; once its session ends one shrink puts experts back on the GPU.
#[tokio::test(start_paused = true)]
async fn a_cold_long_conversation_loads_once_and_shrinks_only_after_its_session() {
    let (supervisor, launcher) = balanced();
    let (large, _) = run(&supervisor, "s/root", 208_192, 1).await.unwrap();
    assert!((208_192..300_000).contains(&large), "{large}");
    assert_eq!(starts(&launcher), 1);
    let experts_in_ram = supervisor.loaded()[0].cpu_moe_layers;
    let moves = supervisor.balanced_sample("main").unwrap();
    assert_eq!((moves.grow_to, moves.shrink_to), (None, None));

    supervisor.end_session("s");
    let shrink_to = supervisor
        .balanced_sample("main")
        .unwrap()
        .shrink_to
        .unwrap();
    assert!(shrink_to < large, "{large} to {shrink_to}");
    let resize = |tokens| Action::ResizePool {
        model: "main".into(),
        tokens,
    };
    // Never under a call, whichever way.
    let lease = supervisor
        .acquire_with("main", "t/root", needs(40_000))
        .await
        .unwrap();
    for tokens in [shrink_to, WINDOW] {
        let refused = supervisor.execute(resize(tokens), Reason::Shrink).await;
        assert!(refused.is_err(), "{tokens}");
    }
    drop(lease);
    supervisor
        .execute(resize(shrink_to), Reason::Shrink)
        .await
        .unwrap();
    let loaded = supervisor.loaded().remove(0);
    assert_eq!((loaded.pool_tokens, loaded.stale), (shrink_to, false));
    assert!(loaded.cpu_moe_layers < experts_in_ram, "{loaded:?}");
    assert_eq!(loaded.context, WINDOW);
    let after = supervisor.balanced_sample("main").unwrap();
    assert_eq!((after.grow_to, after.shrink_to), (None, None));
    assert!(after.moved_ago.is_some());
    assert_eq!(starts(&launcher), 2);
}

/// What was measured of the model, whichever split it ran with, does not make it stale.
#[tokio::test(start_paused = true)]
async fn measurements_of_both_splits_do_not_make_it_stale() {
    let (supervisor, launcher) = balanced();
    let calibration = Calibration::in_memory("test");
    for (lane, measured) in [(Lane::Gpu, 10_300), (Lane::GpuExperts, 9_800)] {
        calibration.record("main", lane, 10_000 * MIB, measured * MIB, 1);
    }
    supervisor.set_calibration(Arc::new(calibration));
    let before = supervisor.launch("main");
    load(&supervisor).await;
    supervisor.mark_stale();
    let loaded = supervisor.loaded().remove(0);
    assert!(!loaded.stale, "{loaded:?}");
    assert_eq!(loaded.pool_tokens, before.pool_tokens);
    assert_eq!(starts(&launcher), 1);
}

/// A refusal at the size of the pool is no smaller window; one well below it is, until the next
/// load.
#[tokio::test(start_paused = true)]
async fn a_refusal_at_the_pool_leaves_the_window_and_a_real_one_lasts_a_load() {
    let (supervisor, _) = balanced();
    let started = u64::from(load(&supervisor).await);
    let window = Some(u64::from(WINDOW));
    assert!(supervisor.context_refused("main", started, Some(started + 500)));
    assert!(supervisor.context_refused("main", started, None));
    assert_eq!(supervisor.planned_context("main"), window);
    // The server holds half of what it was given: a larger pool would not help.
    assert!(!supervisor.context_refused("main", started / 2, None));
    supervisor.note_context_limit("main", started / 2);
    assert_eq!(supervisor.planned_context("main"), Some(started / 2));
    supervisor.unload("main").await.unwrap();
    load(&supervisor).await;
    assert_eq!(supervisor.planned_context("main"), window);
    // At the window itself there is nothing larger.
    run(&supervisor, "s/root", WINDOW, 0).await.unwrap();
    assert_eq!(pool(&supervisor), WINDOW);
    assert!(!supervisor.context_refused("main", u64::from(WINDOW), None));
}

/// A call that reserves the whole context takes what it is expected to read, and grows the pool
/// when that does not fit; one that says nothing takes the pool there is.
#[tokio::test(start_paused = true)]
async fn a_call_without_a_prompt_size_goes_by_what_it_expects_to_read() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    let expecting = |tokens| LocalRequest {
        expected_prompt: Some(tokens),
        ..LocalRequest::default()
    };
    let lease = supervisor
        .acquire_with("main", "s/root", expecting(30_000))
        .await
        .unwrap();
    assert_eq!(lease.max_tokens, Some(REPLY));
    assert_eq!(supervisor.loaded()[0].pool_reserved_tokens, 30_000 + REPLY);
    drop(lease);
    drop(supervisor.acquire("main", "s/root").await.unwrap());
    assert_eq!((pool(&supervisor), starts(&launcher)), (started, 1));
    drop(
        supervisor
            .acquire_with("main", "s/root", expecting(200_000))
            .await
            .unwrap(),
    );
    assert!(pool(&supervisor) >= 208_192);
    assert_eq!(starts(&launcher), 2);
}
