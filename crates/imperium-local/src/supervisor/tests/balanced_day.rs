//! Scripted days of a balanced model. On the first: sessions that grow, bursts of subagents, idle
//! hours, a larger pool that does not start and memory another program takes. On the second:
//! another model beside it, a call that is cancelled, a crash that pauses it and the user's test.
//! The pool governor and the residency controller's look at the loaded models run beside them. What
//! must hold whatever happens is checked at every call and every start.

use super::balanced::{
    REPLY, WINDOW, balanced, balanced_beside_small, loaded_ids, main_model, needs,
};
use super::logged_35b::free_vram;
use super::*;
use crate::elastic::{IDLE_MOVE_EVERY, PoolGovernor, ResizeKind};

/// How often the governor looks (the daemon looks more often).
const LOOK: Duration = Duration::from_secs(60);

fn minutes(n: u64) -> Duration {
    Duration::from_secs(n * 60)
}

/// The day's model and what is counted over it.
struct Day {
    supervisor: Arc<Supervisor>,
    launcher: Arc<FakeLauncher>,
    calls: AtomicUsize,
    /// Calls that ran on a pool they do not fit, which only a pool that cannot grow may do.
    cramped: AtomicUsize,
}

impl Day {
    fn new((supervisor, launcher): (Arc<Supervisor>, Arc<FakeLauncher>)) -> Self {
        Day {
            supervisor,
            launcher,
            calls: AtomicUsize::new(0),
            cramped: AtomicUsize::new(0),
        }
    }

    /// One call of `holder` taking `tokens`, whose reply runs for `reply`.
    async fn call(&self, holder: &str, tokens: u32, reply: Duration) {
        let lease = self
            .supervisor
            .acquire_with("main", holder, needs(tokens))
            .await
            .unwrap_or_else(|error| panic!("{holder}, {tokens} tokens: {error}"));
        self.launcher.replies.fetch_add(1, Ordering::SeqCst);
        self.calls.fetch_add(1, Ordering::SeqCst);
        let loaded = main_model(&self.supervisor).expect("it runs the call");
        if tokens > loaded.pool_tokens {
            self.cramped.fetch_add(1, Ordering::SeqCst);
            assert_eq!(
                loaded.context, loaded.pool_tokens,
                "{holder}: a call runs on a pool it does not fit only when that is the window"
            );
        }
        tokio::time::sleep(reply).await;
        self.launcher.replies.fetch_sub(1, Ordering::SeqCst);
        drop(lease);
    }

    /// A turn of a session: its conversation grows from `from` to `to` over `calls` calls.
    async fn turn(&self, holder: &str, (from, to): (u32, u32), calls: u32) {
        let _turn = self.supervisor.attach("main", holder);
        for n in 1..=calls {
            let tokens = from + (to - from) / calls * n;
            self.call(holder, tokens, Duration::from_secs(20)).await;
            // Its tools run.
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    }

    /// `count` subagents of `session` at once, three calls each.
    async fn burst(&self, session: &str, count: u32) {
        let agents = (0..count).map(|n| async move {
            let holder = format!("{session}/sub{n}");
            self.turn(&holder, (20_000, 46_000), 3).await;
        });
        futures_util::future::join_all(agents).await;
    }

    fn pool(&self) -> u32 {
        main_model(&self.supervisor).map_or(0, |loaded| loaded.pool_tokens)
    }

    /// A short call to the second model.
    async fn small_call(&self) {
        let lease = self.supervisor.acquire("small", "t/root").await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        drop(lease);
    }

    fn starts(&self) -> usize {
        self.launcher.launches.load(Ordering::SeqCst)
    }

    /// One look of the residency controller (`plan` in `imperium-core`): a crashed model is
    /// unloaded, and so is a stale one nobody uses. Idle unloads go by the real clock, so the
    /// script does them itself.
    async fn controller_looks(&self) {
        for model in self.supervisor.loaded() {
            let unused = model.slots_in_use == 0 && model.queued == 0 && !model.claimed;
            let reason = if model.crashed {
                Reason::Crashed
            } else if model.stale && unused {
                Reason::Config
            } else {
                continue;
            };
            let unload = Action::Unload {
                model: model.model_id,
            };
            // Refused when it was taken up again meanwhile.
            let _ = self.supervisor.execute(unload, reason).await;
        }
    }
}

/// Runs the pool governor over `day` until dropped, as the residency controller does; notes when
/// it moved the pool and which way.
async fn govern(day: &Day, moves: &Mutex<Vec<(Duration, ResizeKind)>>) {
    let begun = tokio::time::Instant::now();
    let mut governor = PoolGovernor::default();
    loop {
        tokio::time::sleep(LOOK).await;
        day.controller_looks().await;
        let samples = day.supervisor.pool_samples().await;
        for resize in governor.step(begun.elapsed(), &samples) {
            let need = lock(&day.supervisor.memory).balanced.need("main");
            if resize.kind == ResizeKind::Shrink {
                assert!(
                    resize.tokens >= need.saturating_mul(2).min(WINDOW),
                    "{} for a live need of {need}",
                    resize.tokens
                );
            }
            let action = Action::ResizePool {
                model: resize.model,
                tokens: resize.tokens,
            };
            let done = day.supervisor.execute(action, Reason::Shrink).await;
            if done.is_ok() {
                lock(moves).push((begun.elapsed(), resize.kind));
            }
        }
    }
}

async fn script(day: &Day) {
    let sleep = |n| tokio::time::sleep(minutes(n));
    // Morning: a session grows past the starting pool while a second one works beside it.
    let growing = day.turn("s1/root", (30_000, 180_000), 10);
    let beside = day.turn("s2/root", (20_000, 60_000), 12);
    tokio::join!(growing, beside);
    assert!(day.pool() >= 180_000);
    assert_eq!(
        day.launcher.launches.load(Ordering::SeqCst),
        2,
        "one growth"
    );
    // A burst of subagents on top fits by taking turns.
    tokio::join!(day.burst("s1", 5), day.turn("s2/root", (60_000, 80_000), 4));
    assert_eq!(day.launcher.launches.load(Ordering::SeqCst), 2);

    // The long session is deleted and the other one pauses: the experts come back, once.
    day.supervisor.end_session("s1");
    let wide = day.pool();
    sleep(50).await;
    assert!(day.pool() < wide, "{wide}");
    let after_shrink = day.launcher.launches.load(Ordering::SeqCst);
    assert_eq!(after_shrink, 3);
    sleep(120).await;
    assert_eq!(day.launcher.launches.load(Ordering::SeqCst), 3, "settled");

    // Afternoon: larger pools do not start for a while. The session goes on with the pool there is.
    let working = day.pool();
    day.launcher.most_pool.store(working, Ordering::SeqCst);
    day.turn("s3/root", (100_000, 260_000), 8).await;
    assert_eq!(day.pool(), working);
    assert!(day.cramped.swap(0, Ordering::SeqCst) > 0);
    let after_failure = day.launcher.launches.load(Ordering::SeqCst);
    // The larger pool twice, the old one again, and nothing for the calls after that.
    assert_eq!(after_failure, after_shrink + 3);
    assert_eq!(day.supervisor.unusable_cause("main"), None);
    day.launcher.most_pool.store(0, Ordering::SeqCst);

    // By the time they would start again, another program holds the memory. It gives it back later.
    free_vram(&day.supervisor, 8_192);
    sleep(61).await;
    assert_eq!(day.pool(), working);
    day.turn("s3/root", (150_000, 260_000), 4).await;
    assert!(day.cramped.swap(0, Ordering::SeqCst) > 0);
    free_vram(&day.supervisor, 13_110);
    sleep(61).await;
    day.turn("s3/root", (200_000, 260_000), 3).await;
    assert_eq!(day.cramped.load(Ordering::SeqCst), 0);
    assert!(day.pool() >= 260_000);

    // Evening: everyone at once, beside the long conversation.
    tokio::join!(
        day.burst("s2", 6),
        day.burst("s4", 6),
        day.turn("s3/root", (260_000, 300_000), 5)
    );
    sleep(180).await;
}

#[tokio::test(start_paused = true)]
async fn a_day_of_sessions_bursts_idle_hours_and_failures() {
    let day = Day::new(balanced());
    let moves = Mutex::new(Vec::new());
    tokio::select! {
        () = script(&day) => {}
        () = govern(&day, &moves) => unreachable!("it runs until the day is over"),
    }

    assert_eq!(
        day.launcher.starts_under_a_reply.load(Ordering::SeqCst),
        0,
        "no server was replaced under a running reply"
    );
    assert_eq!(day.launcher.running.load(Ordering::SeqCst), 1);
    assert!(day.calls.load(Ordering::SeqCst) > 90);
    let moves = lock(&moves).clone();
    assert!(!moves.is_empty());
    for pair in moves.windows(2) {
        let apart = pair[1].0 - pair[0].0;
        assert!(apart >= IDLE_MOVE_EVERY, "{moves:?}");
    }
    // Every start is one of a growth, an idle move or the failure in the script: no loop.
    let starts = day.launcher.launches.load(Ordering::SeqCst);
    assert!(starts <= 8 + moves.len(), "{starts} starts, {moves:?}");
    assert_eq!(day.supervisor.loaded()[0].context, WINDOW);
    assert!(day.pool() >= REPLY);
}

async fn script_beside_another_model(day: &Day) {
    // Both are loaded side by side.
    day.small_call().await;
    day.turn("s1/root", (30_000, 110_000), 4).await;
    assert_eq!(loaded_ids(&day.supervisor), ["main", "small"]);
    assert_eq!(day.starts(), 2);

    // The user sends a huge message while a reply runs, thinks better of it and deletes the
    // session. The model is not restarted for nobody.
    let cancelled = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let huge = day.call("s3/root", 200_000, Duration::from_secs(5));
        let stopped = tokio::time::timeout(Duration::from_secs(10), huge).await;
        assert!(stopped.is_err(), "it still waited for the running reply");
        day.supervisor.end_session("s3");
    };
    tokio::join!(
        day.call("s2/root", 60_000, Duration::from_secs(90)),
        cancelled
    );
    tokio::time::sleep(minutes(5)).await;
    assert_eq!(day.starts(), 2, "nothing was restarted or unloaded");
    assert_eq!(loaded_ids(&day.supervisor), ["main", "small"]);

    // A long conversation takes the room of the idle model, never a smaller window.
    day.turn("s1/root", (150_000, 350_000), 6).await;
    assert_eq!(loaded_ids(&day.supervisor), ["main"]);
    assert!(day.pool() >= 350_000);
    assert!(day.starts() <= 4, "two growths at most: {}", day.starts());
    // The other model comes back for a call, and goes again for the conversation.
    let before = day.starts();
    day.small_call().await;
    day.turn("s1/root", (300_000, 340_000), 2).await;
    assert_eq!(loaded_ids(&day.supervisor), ["main"]);
    assert_eq!(day.starts(), before + 2, "once each");
    assert_eq!(day.cramped.load(Ordering::SeqCst), 0);

    // The device is lost while nobody calls. The model is paused, and calls say so.
    *lock(&day.launcher.exit_reason) = Some("backend failed: VK_ERROR_DEVICE_LOST".into());
    tokio::time::sleep(2 * LOOK).await;
    *lock(&day.launcher.exit_reason) = None;
    assert!(loaded_ids(&day.supervisor).is_empty());
    let before = day.starts();
    let paused = day
        .supervisor
        .acquire_with("main", "s1/root", needs(340_000));
    let error = paused.await.unwrap_err();
    assert!(error.contains("graphics device loss"), "{error}");
    tokio::time::sleep(minutes(5)).await;
    assert_eq!(day.starts(), before, "nothing starts it by itself");

    // The large pool does not start any more: the user's test ends with one that does, and the
    // conversation goes on in the window that leaves.
    day.launcher.most_pool.store(200_000, Ordering::SeqCst);
    let test = day
        .supervisor
        .acquire_for_test("main", LocalRequest::default());
    drop(test.await.unwrap());
    assert_eq!(day.supervisor.recovery_problem("main"), None);
    assert_eq!(day.starts(), before + 2);
    day.turn("s1/root", (320_000, 340_000), 2).await;
    assert!(day.cramped.swap(0, Ordering::SeqCst) > 0);
    assert_eq!(day.starts(), before + 2, "no start is tried for nothing");

    // Unloaded over a long break, by the end of which large pools start again.
    day.supervisor.unload("main").await.unwrap();
    day.launcher.most_pool.store(0, Ordering::SeqCst);
    tokio::time::sleep(minutes(61)).await;
    day.turn("s1/root", (320_000, 340_000), 2).await;
    assert_eq!(day.cramped.load(Ordering::SeqCst), 0);
    assert_eq!(day.starts(), before + 3);
}

#[tokio::test(start_paused = true)]
async fn a_day_beside_another_model_with_a_cancelled_call_and_a_pause() {
    let day = Day::new(balanced_beside_small());
    let moves = Mutex::new(Vec::new());
    tokio::select! {
        () = script_beside_another_model(&day) => {}
        () = govern(&day, &moves) => unreachable!("it runs until the day is over"),
    }
    assert_eq!(
        day.launcher.starts_under_a_reply.load(Ordering::SeqCst),
        0,
        "no server was replaced under a running reply"
    );
    assert_eq!(day.launcher.running.load(Ordering::SeqCst), 1);
    assert!(lock(&moves).is_empty(), "nothing was idle for long enough");
}
