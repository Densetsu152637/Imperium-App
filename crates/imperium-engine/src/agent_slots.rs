//! `agents.max_concurrent`: how many of a session's subagents run at once.
//!
//! Each depth of delegation has its own places. A subagent holds one only while it runs, and it
//! only ever waits for agents deeper than itself, so a full level cannot deadlock the session.
//! An agent resumed by another is counted below its resumer for the same reason. Chunk agents
//! keep their own gate, and agents placed on a pool worker run on that machine.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};

/// The step a subagent shows while every place of its level is taken.
pub(crate) const WAITING: &str = "waiting for an agent slot";

#[derive(Default, Debug)]
pub(crate) struct AgentSlots {
    /// 0 is no cap. Set once, when the session is made.
    cap: AtomicU32,
    state: Mutex<State>,
}

#[derive(Default, Debug)]
struct State {
    levels: HashMap<usize, Arc<Semaphore>>,
    /// The least level of an agent that another agent resumed.
    floors: HashMap<String, usize>,
    queued: HashMap<String, Queued>,
}

#[derive(Debug)]
struct Queued {
    /// The agents above it.
    above: Vec<String>,
    cancel: Arc<Notify>,
}

/// What a subagent that asked for a place may do.
pub(crate) enum Seat {
    /// Run, holding the place until this is dropped (`None`: there is nothing to hold).
    Run(Option<OwnedSemaphorePermit>),
    /// It was cancelled while it waited: it ends without running.
    Cancelled,
}

/// Takes a waiting agent off the list, however its wait ends.
struct Waiting<'a> {
    slots: &'a AgentSlots,
    id: &'a str,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.slots.state().queued.remove(self.id);
    }
}

impl AgentSlots {
    pub(crate) fn set_cap(&self, cap: u32) {
        self.cap.store(cap, Ordering::Relaxed);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `lineage` is the agent and its ancestors, nearest first, without the root.
    fn level(state: &State, lineage: &[String]) -> usize {
        lineage.iter().rev().fold(0, |above, id| {
            (above + 1).max(state.floors.get(id).copied().unwrap_or(0))
        })
    }

    /// Notes that the agent of `resumer` (its lineage) resumed `id`, and may wait for it.
    pub(crate) fn resumed_by(&self, id: &str, resumer: &[String]) {
        let mut state = self.state();
        let floor = Self::level(&state, resumer) + 1;
        let held = state.floors.entry(id.to_string()).or_default();
        *held = (*held).max(floor);
    }

    /// Takes a place for `lineage`'s first agent, waiting for one when its level is full.
    /// `queued` runs once if it has to wait. The wait ends without a place when `interrupted`
    /// resolves: the caller's turn then stops at its own safe point.
    pub(crate) async fn acquire(
        &self,
        lineage: &[String],
        queued: impl FnOnce(),
        interrupted: impl Future<Output = ()>,
    ) -> Seat {
        let cap = self.cap.load(Ordering::Relaxed);
        let (Some(id), false) = (lineage.first(), cap == 0) else {
            return Seat::Run(None);
        };
        let cancel = Arc::new(Notify::new());
        let places = {
            let mut state = self.state();
            let level = Self::level(&state, lineage);
            let places = Arc::clone(state.levels.entry(level).or_insert_with(|| {
                Arc::new(Semaphore::new(
                    usize::try_from(cap).unwrap_or(Semaphore::MAX_PERMITS),
                ))
            }));
            if let Ok(place) = Arc::clone(&places).try_acquire_owned() {
                return Seat::Run(Some(place));
            }
            state.queued.insert(
                id.clone(),
                Queued {
                    above: lineage[1..].to_vec(),
                    cancel: Arc::clone(&cancel),
                },
            );
            places
        };
        let _waiting = Waiting { slots: self, id };
        queued();
        tokio::select! {
            biased;
            () = cancel.notified() => Seat::Cancelled,
            () = interrupted => Seat::Run(None),
            place = places.acquire_owned() => Seat::Run(place.ok()),
        }
    }

    /// Cancels `id` if it is waiting for a place; says whether it was.
    pub(crate) fn cancel(&self, id: &str) -> bool {
        self.state().queued.get(id).is_some_and(|queued| {
            queued.cancel.notify_one();
            true
        })
    }

    /// Cancels every agent below `id` that is waiting for a place.
    pub(crate) fn cancel_below(&self, id: &str) {
        for queued in self.state().queued.values() {
            if queued.above.iter().any(|above| above == id) {
                queued.cancel.notify_one();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::time::Duration;

    use super::*;

    fn lineage(ids: &[&str]) -> Vec<String> {
        ids.iter().map(ToString::to_string).collect()
    }

    fn capped(cap: u32) -> Arc<AgentSlots> {
        let slots = Arc::new(AgentSlots::default());
        slots.set_cap(cap);
        slots
    }

    async fn now(slots: &AgentSlots, ids: &[&str]) -> Option<Seat> {
        tokio::time::timeout(
            Duration::from_millis(50),
            slots.acquire(&lineage(ids), || {}, pending()),
        )
        .await
        .ok()
    }

    #[tokio::test]
    async fn a_full_level_waits_and_then_runs() {
        let slots = capped(1);
        let first = now(&slots, &["t1"]).await;
        assert!(matches!(first, Some(Seat::Run(Some(_)))));
        assert!(now(&slots, &["t2"]).await.is_none());
        drop(first);
        assert!(matches!(
            now(&slots, &["t2"]).await,
            Some(Seat::Run(Some(_)))
        ));
    }

    #[tokio::test]
    async fn no_cap_holds_nothing() {
        let slots = capped(0);
        assert!(matches!(now(&slots, &["t1"]).await, Some(Seat::Run(None))));
    }

    #[tokio::test]
    async fn nested_agents_at_a_cap_of_one_do_not_deadlock() {
        let slots = capped(1);
        let one = now(&slots, &["t1"]).await;
        let two = now(&slots, &["t2", "t1"]).await;
        let three = now(&slots, &["t3", "t2", "t1"]).await;
        for seat in [one, two, three] {
            assert!(matches!(seat, Some(Seat::Run(Some(_)))));
        }
    }

    #[tokio::test]
    async fn an_agent_resumed_by_a_deeper_one_is_counted_below_it() {
        let slots = capped(1);
        let _one = now(&slots, &["t1"]).await;
        let _two = now(&slots, &["t2", "t1"]).await;
        slots.resumed_by("t3", &lineage(&["t2", "t1"]));
        assert!(matches!(
            now(&slots, &["t3"]).await,
            Some(Seat::Run(Some(_)))
        ));
    }

    #[tokio::test]
    async fn cancelling_a_queued_agent_or_its_parent_ends_the_wait() {
        for by_parent in [false, true] {
            let slots = capped(1);
            let _held = now(&slots, &["t2", "t1"]).await;
            let waiting = Arc::clone(&slots);
            let (queued, is_queued) = tokio::sync::oneshot::channel();
            let task = tokio::spawn(async move {
                let lineage = lineage(&["t3", "t1"]);
                let queued = move || {
                    let _ = queued.send(());
                };
                matches!(
                    waiting.acquire(&lineage, queued, pending()).await,
                    Seat::Cancelled
                )
            });
            is_queued.await.unwrap();
            if by_parent {
                slots.cancel_below("t1");
            } else {
                assert!(slots.cancel("t3"));
            }
            assert!(task.await.unwrap());
            assert!(!slots.cancel("t3"));
        }
    }
}
