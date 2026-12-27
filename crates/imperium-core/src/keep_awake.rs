//! `initiative.keep_awake`: one counted request to stay awake, held while an agent's turn, its
//! review or a turn of a session it started runs, and given back when the turn ends, is paused or
//! waits for the user.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use imperium_ipc::{Awake, SystemAwake};
use imperium_protocol::session::SessionStatus;
use tokio::sync::broadcast::error::RecvError;

use crate::DaemonState;

/// How long a change of a session's status may go unseen.
const LOOK: Duration = Duration::from_millis(500);

struct State {
    holder: Arc<dyn Awake>,
    count: usize,
    held: Option<Box<dyn Send>>,
    unavailable: Option<String>,
}

/// The daemon's one keep-awake request.
#[derive(Clone)]
pub(crate) struct KeepAwake(Arc<Mutex<State>>);

impl std::fmt::Debug for KeepAwake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeepAwake")
    }
}

impl Default for KeepAwake {
    fn default() -> Self {
        KeepAwake(Arc::new(Mutex::new(State {
            holder: Arc::new(SystemAwake),
            count: 0,
            held: None,
            unavailable: None,
        })))
    }
}

impl KeepAwake {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Puts another way of asking in place, for tests.
    pub(crate) fn set_holder(&self, holder: Arc<dyn Awake>) {
        self.state().holder = holder;
    }

    /// Why the last request could not be made.
    pub(crate) fn unavailable(&self) -> Option<String> {
        self.state().unavailable.clone()
    }

    /// Counts one more worker; the first asks. Work goes on when asking fails.
    fn acquire(&self) -> Worker {
        let mut state = self.state();
        state.count += 1;
        if state.held.is_none() {
            match state.holder.hold() {
                Ok(held) => {
                    state.held = Some(held);
                    state.unavailable = None;
                }
                Err(why) => state.unavailable = Some(why),
            }
        }
        Worker(self.clone())
    }
}

struct Worker(KeepAwake);

impl Drop for Worker {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.count = state.count.saturating_sub(1);
        if state.count == 0 {
            state.held = None;
        }
    }
}

/// Counts `session` as a worker whenever one of its turns runs, for as long as it lives.
pub(crate) fn watch(daemon: &Arc<DaemonState>, session: &Arc<imperium_engine::Session>) {
    let weak = Arc::downgrade(daemon);
    let mut events = session.subscribe();
    let session = Arc::downgrade(session);
    tokio::spawn(async move {
        let mut worker = None;
        loop {
            let (Some(daemon), Some(session)) = (weak.upgrade(), session.upgrade()) else {
                return;
            };
            let working = daemon.settings().initiative.keep_awake
                && !session.is_stopped()
                && session.status().0 == SessionStatus::Working;
            if !working {
                worker = None;
            } else if worker.is_none() {
                worker = Some(daemon.keep_awake().acquire());
            }
            drop((daemon, session));
            tokio::select! {
                received = events.recv() => {
                    if matches!(received, Err(RecvError::Closed)) {
                        return;
                    }
                }
                () = tokio::time::sleep(LOOK) => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct Fake {
        asked: Arc<AtomicUsize>,
        live: Arc<AtomicUsize>,
        refuse: bool,
    }

    struct Held(Arc<AtomicUsize>);

    impl Drop for Held {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    impl Awake for Fake {
        fn hold(&self) -> Result<Box<dyn Send>, String> {
            self.asked.fetch_add(1, Ordering::SeqCst);
            if self.refuse {
                return Err("no tool".into());
            }
            self.live.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(Held(Arc::clone(&self.live))))
        }
    }

    #[test]
    fn workers_share_one_request_and_the_last_gives_it_back() {
        let awake = KeepAwake::default();
        let fake = Fake::default();
        let (asked, live) = (Arc::clone(&fake.asked), Arc::clone(&fake.live));
        awake.set_holder(Arc::new(fake));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        let first = awake.acquire();
        let second = awake.acquire();
        drop(first);
        assert_eq!(
            (asked.load(Ordering::SeqCst), live.load(Ordering::SeqCst)),
            (1, 1)
        );
        drop(second);
        assert_eq!(live.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_refused_request_is_reported_and_the_worker_goes_on() {
        let awake = KeepAwake::default();
        awake.set_holder(Arc::new(Fake {
            refuse: true,
            ..Fake::default()
        }));
        let _worker = awake.acquire();
        assert_eq!(awake.unavailable().as_deref(), Some("no tool"));
    }
}
