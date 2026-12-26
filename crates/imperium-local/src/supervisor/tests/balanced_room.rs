//! What gives way to a balanced pool before its window shrinks: a model nobody generates on, and
//! what the local whisper holds.

use super::balanced::{
    WINDOW, balanced, balanced_beside_small, load, loaded_ids, main_model, needs, pool, run, starts,
};
use super::*;

/// The conversation of a call that fits only with the small model out of the way.
const LONG: u32 = 350_000;

async fn load_small(supervisor: &Supervisor) {
    drop(supervisor.acquire("small", "t/root").await.unwrap());
}

/// Both fit one beside the other until a conversation needs the memory of the idle one: one swap,
/// and the window never moves.
#[tokio::test(start_paused = true)]
async fn an_idle_model_is_swapped_out_for_a_growth() {
    let (supervisor, launcher) = balanced_beside_small();
    load_small(&supervisor).await;
    load(&supervisor).await;
    assert_eq!(loaded_ids(&supervisor), ["main", "small"], "side by side");
    let (grown, _) = run(&supervisor, "s/root", LONG, 1).await.unwrap();
    assert!(grown >= LONG, "{grown}");
    assert_eq!(loaded_ids(&supervisor), ["main"]);
    assert_eq!(starts(&launcher), 3, "each once, and one growth");
    assert_eq!(supervisor.planned_context("main"), Some(u64::from(WINDOW)));
}

#[tokio::test(start_paused = true)]
async fn an_idle_model_is_swapped_out_for_a_cold_load() {
    let (supervisor, launcher) = balanced_beside_small();
    load_small(&supervisor).await;
    let (sized, _) = run(&supervisor, "s/root", LONG, 1).await.unwrap();
    assert!(sized >= LONG, "{sized}");
    assert_eq!(loaded_ids(&supervisor), ["main"]);
    assert_eq!(starts(&launcher), 2);
}

/// A model that generates keeps its memory. The pool is then the most that fits beside it with
/// every layer on the GPU, and the agents are told that this is their window.
#[tokio::test(start_paused = true)]
async fn a_generating_model_stays_and_the_window_is_what_fits_beside_it() {
    for warm in [false, true] {
        let (supervisor, _) = balanced_beside_small();
        let reply = supervisor.acquire("small", "t/root").await.unwrap();
        if warm {
            load(&supervisor).await;
        }
        let call = supervisor.acquire_with("main", "s/root", needs(LONG));
        drop(call.await.unwrap());
        assert_eq!(loaded_ids(&supervisor), ["main", "small"], "warm: {warm}");
        let main = main_model(&supervisor).unwrap();
        assert!(main.all_layers_on_gpu, "{main:?}");
        assert!((100_000..LONG).contains(&main.pool_tokens), "{main:?}");
        assert_eq!(main.context, main.pool_tokens, "warm: {warm}");
        drop(reply);
    }
}

/// Holds memory beside the models until it is asked for it.
#[derive(Debug)]
struct Whisper {
    supervisor: Weak<Supervisor>,
    asked: AtomicUsize,
}

impl SideLoad for Whisper {
    fn yield_now(&self) {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if let Some(supervisor) = self.supervisor.upgrade() {
            supervisor.set_side_load(0, 0);
        }
    }
}

/// The whisper is asked for its memory too, and left alone while a call fits beside it.
#[tokio::test(start_paused = true)]
async fn what_the_whisper_holds_is_asked_back_before_the_window_shrinks() {
    for warm in [false, true] {
        let (supervisor, _) = balanced();
        let whisper = Arc::new(Whisper {
            supervisor: Arc::downgrade(&supervisor),
            asked: AtomicUsize::new(0),
        });
        let holder: Arc<dyn SideLoad> = whisper.clone();
        supervisor.set_side_yielder(Arc::downgrade(&holder));
        supervisor.set_side_load(5 * GIB, 0);
        if warm {
            load(&supervisor).await;
            assert_eq!(whisper.asked.load(Ordering::SeqCst), 0);
        }
        let (ran_on, _) = run(&supervisor, "s/root", LONG, 1).await.unwrap();
        assert!(ran_on >= LONG, "warm: {warm}, {ran_on}");
        assert_eq!(whisper.asked.load(Ordering::SeqCst), 1, "warm: {warm}");
        assert_eq!(pool(&supervisor), ran_on);
    }
}
