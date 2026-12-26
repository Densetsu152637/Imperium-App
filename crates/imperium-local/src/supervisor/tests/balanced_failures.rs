//! Growths of a balanced pool that come to nothing. A larger pool that does not start is
//! remembered also when the start paused the model, so the user's test begins with a pool that
//! worked; and a call that is cancelled takes its growth with it.

use super::balanced::{balanced, load, needs, pool, run, starts, wait_s};
use super::*;

const DEVICE_LOST: &str = "backend failed: VK_ERROR_DEVICE_LOST";

/// The start at the larger pool loses the device. The model stays paused, with nothing tried again
/// by itself, and the user's test starts it with the pool it ran with before.
#[tokio::test(start_paused = true)]
async fn a_test_after_a_larger_pool_lost_the_device_starts_with_the_pool_that_worked() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    *lock(&launcher.start_error) = Some(DEVICE_LOST.into());
    let error = supervisor
        .acquire_with("main", "s/root", needs(208_192))
        .await
        .unwrap_err();
    assert!(error.contains("graphics device loss"), "{error}");
    assert_eq!(starts(&launcher), 2, "the larger pool once, and no other");
    assert!(supervisor.recovery_problem("main").is_some());

    *lock(&launcher.start_error) = None;
    let test = supervisor.acquire_for_test("main", LocalRequest::default());
    drop(test.await.unwrap());
    assert_eq!((pool(&supervisor), starts(&launcher)), (started, 3));
    assert_eq!(supervisor.recovery_problem("main"), None);
}

/// A model paused by a crash while it ran is tested with the larger pool a call has asked for
/// since. That pool does not start for another reason: the pause from before the test does not
/// keep it from going back to the pool that worked.
#[tokio::test(start_paused = true)]
async fn a_larger_pool_that_fails_during_a_test_falls_back_too() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    *lock(&launcher.exit_reason) = Some(DEVICE_LOST.into());
    let crashed = Action::Unload {
        model: "main".into(),
    };
    supervisor.execute(crashed, Reason::Crashed).await.unwrap();
    *lock(&launcher.exit_reason) = None;
    let paused = supervisor.acquire_with("main", "s/root", needs(208_192));
    assert!(paused.await.unwrap_err().contains("graphics device loss"));
    assert_eq!(starts(&launcher), 1);

    launcher.most_pool.store(started, Ordering::SeqCst);
    let test = supervisor.acquire_for_test("main", LocalRequest::default());
    drop(test.await.unwrap());
    assert_eq!(
        (pool(&supervisor), starts(&launcher)),
        (started, 3),
        "the larger pool, then the old one"
    );
    assert_eq!(supervisor.recovery_problem("main"), None);
    assert_eq!(supervisor.unusable_cause("main"), None);
}

/// The user stops the turn whose call needs a larger pool while the running reply is waited for:
/// the model is not left flagged to restart, so the controller does not unload it.
#[tokio::test(start_paused = true)]
async fn a_cancelled_call_takes_its_growth_with_it() {
    let (supervisor, launcher) = balanced();
    let started = load(&supervisor).await;
    let reply = run(&supervisor, "s/long", 60_000, 20);
    wait_s(1).await;
    let large = run(&supervisor, "s/large", 208_192, 5);
    wait_s(1).await;
    assert!(supervisor.loaded()[0].stale, "it drains to restart");
    large.abort();
    assert!(large.await.unwrap_err().is_cancelled());
    assert!(!supervisor.loaded()[0].stale);
    // Nobody is held back meanwhile.
    let small = run(&supervisor, "s/small", 20_000, 1).await.unwrap();
    assert_eq!(small.0, started);
    assert!(!reply.is_finished());
    reply.await.unwrap();
    assert!(!supervisor.loaded()[0].stale);
    assert_eq!((pool(&supervisor), starts(&launcher)), (started, 1));
}
