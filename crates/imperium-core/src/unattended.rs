//! The order unattended turns take on the local models: one model at a time, oldest first, with
//! the turns that use the loaded model side by side while it has free slots.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use imperium_api::LoadView;
use imperium_engine::{TurnTicket, UnattendedTurns};
use tokio::sync::Notify;

#[derive(Debug, Default)]
struct State {
    /// The model the admitted turns use, and how many they are.
    held: Option<(String, u32)>,
    /// Waiting turns, oldest first: their number and model.
    queue: VecDeque<(u64, String)>,
    next: u64,
}

#[derive(Debug, Default)]
pub(crate) struct UnattendedGate {
    state: Mutex<State>,
    changed: Notify,
}

/// A waiting turn, taken out of the queue however its wait ends.
struct Waiting {
    gate: Arc<UnattendedGate>,
    number: u64,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.gate
            .state()
            .queue
            .retain(|(number, _)| *number != self.number);
        self.gate.changed.notify_waiters();
    }
}

/// An admitted turn.
struct Place(Arc<UnattendedGate>);

impl Drop for Place {
    fn drop(&mut self) {
        let mut state = self.0.state();
        if let Some((_, turns)) = &mut state.held {
            *turns -= 1;
            if *turns == 0 {
                state.held = None;
            }
        }
        drop(state);
        self.0.changed.notify_waiters();
    }
}

impl UnattendedGate {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn try_admit(&self, number: u64, model: &str, slots: u32) -> bool {
        let mut state = self.state();
        let Some(position) = state.queue.iter().position(|(n, _)| *n == number) else {
            return false;
        };
        let free = match &state.held {
            None => position == 0,
            // A turn does not pass an older one that waits for another model.
            Some((held, turns)) => {
                held == model
                    && *turns < slots.max(1)
                    && state.queue.iter().take(position).all(|(_, m)| m == model)
            }
        };
        if free {
            state.queue.remove(position);
            state.held.get_or_insert_with(|| (model.to_string(), 0)).1 += 1;
        }
        free
    }

    async fn admit(self: Arc<Self>, model: String, slots: u32) -> TurnTicket {
        let number = {
            let mut state = self.state();
            state.next += 1;
            let number = state.next;
            state.queue.push_back((number, model.clone()));
            number
        };
        let _waiting = Waiting {
            gate: Arc::clone(&self),
            number,
        };
        loop {
            // Listen before looking, so a release between the two is not missed.
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.try_admit(number, &model, slots) {
                return Box::new(Place(Arc::clone(&self)));
            }
            changed.await;
        }
    }
}

/// What a session gets of the daemon for its unattended turns.
pub(crate) struct SessionTurns {
    pub(crate) load: Arc<dyn LoadView>,
    pub(crate) gate: Arc<UnattendedGate>,
}

impl UnattendedTurns for SessionTurns {
    fn load(&self) -> Arc<dyn LoadView> {
        Arc::clone(&self.load)
    }

    fn admit(
        &self,
        model: String,
        slots: u32,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TurnTicket> + Send>> {
        Box::pin(Arc::clone(&self.gate).admit(model, slots))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    async fn waits(gate: &Arc<UnattendedGate>, model: &str, slots: u32) -> bool {
        let admit = Arc::clone(gate).admit(model.to_string(), slots);
        tokio::time::timeout(Duration::from_millis(20), admit)
            .await
            .is_err()
    }

    #[tokio::test]
    async fn one_model_at_a_time_side_by_side_while_slots_are_free() {
        let gate = Arc::new(UnattendedGate::default());
        let first = Arc::clone(&gate).admit("a".into(), 2).await;
        let second = Arc::clone(&gate).admit("a".into(), 2).await;
        assert!(waits(&gate, "a", 2).await);
        assert!(waits(&gate, "b", 2).await);
        drop(first);
        assert!(waits(&gate, "b", 2).await);
        drop(second);
        assert!(!waits(&gate, "b", 2).await);
    }

    #[tokio::test]
    async fn an_older_turn_is_not_passed_and_a_dropped_wait_leaves_the_queue() {
        let gate = Arc::new(UnattendedGate::default());
        let held = Arc::clone(&gate).admit("a".into(), 4).await;
        let older = tokio::spawn(Arc::clone(&gate).admit("b".into(), 1));
        tokio::task::yield_now().await;
        assert!(waits(&gate, "a", 4).await);
        older.abort();
        let _ = older.await;
        assert!(!waits(&gate, "a", 4).await);
        drop(held);
        assert!(gate.state().held.is_none());
    }
}
