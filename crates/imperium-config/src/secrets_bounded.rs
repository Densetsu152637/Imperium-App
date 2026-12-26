//! A time limit on every call to a secret store that can block: the macOS login keychain waits
//! for a user to unlock or approve it, and a daemon under launchd with no logged-in GUI session
//! has nobody to do either, so a bare call never returns and every Ratio session start hangs.
//!
//! [`BoundedSecrets`] runs each call on its own thread and gives up after a time limit,
//! reporting the store as unavailable with the error kind [`SecretError::is_keychain_unavailable`]
//! recognises. The daemon then keeps Ratio's state in memory exactly as it does on headless
//! Linux. The wrapper is platform-independent; [`crate::AutoSecrets`] applies it to the macOS
//! keychain only.
//!
//! After a call times out the wrapper reports the store unavailable at once, without another
//! thread, for [`KEYCHAIN_RETRY_AFTER`]; the first call after that is a fresh probe, so a keychain
//! the user unlocks later is picked up without a restart. The cooldown also bounds the threads
//! left stuck in a keychain that never answers: at most one call is in flight at a time. While it
//! is within its time limit the others wait their turn, in order and no longer than that limit; once
//! it timed out they fail as unavailable at once until it returns. So a keychain that never answers
//! holds one thread, not one per call.
//!
//! A call that timed out is abandoned, not cancelled: a store or delete the keychain was slow to
//! start may still apply after the caller was told it failed. Callers treat an unavailable store as
//! "state unknown", which Ratio does by keeping its state in memory.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::secrets::{Sealed, SecretError, SecretName, SecretStore, Unguarded};

/// How long one keychain call may take before the store is reported unavailable.
pub const KEYCHAIN_CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a timed-out store stays reported unavailable before the next call probes it again.
pub const KEYCHAIN_RETRY_AFTER: Duration = Duration::from_secs(30);

/// A store whose every call is bounded by a time limit.
pub struct BoundedSecrets {
    inner: Arc<dyn SecretStore>,
    timeout: Duration,
    retry_after: Duration,
    /// When set and in the future, the store timed out recently and is reported unavailable.
    unavailable_until: Mutex<Option<Instant>>,
    /// Set while a call is running on its thread, abandoned or not.
    in_flight: Arc<AtomicBool>,
    /// Set when the running call timed out; it may never return, so nobody waits for it.
    abandoned: AtomicBool,
    /// The callers that wait for the running call, the first one next.
    waiting: Mutex<VecDeque<u64>>,
    next_caller: AtomicU64,
}

/// Clears the in-flight flag when the call's thread ends, including by panic.
struct InFlight(Arc<AtomicBool>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl fmt::Debug for BoundedSecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundedSecrets")
            .field("inner", &self.inner)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

impl BoundedSecrets {
    /// Bounds `inner` with [`KEYCHAIN_CALL_TIMEOUT`] and [`KEYCHAIN_RETRY_AFTER`].
    pub fn new(inner: Arc<dyn SecretStore>) -> Self {
        BoundedSecrets::with_limits(inner, KEYCHAIN_CALL_TIMEOUT, KEYCHAIN_RETRY_AFTER)
    }

    pub(crate) fn with_limits(
        inner: Arc<dyn SecretStore>,
        timeout: Duration,
        retry_after: Duration,
    ) -> Self {
        BoundedSecrets {
            inner,
            timeout,
            retry_after,
            unavailable_until: Mutex::new(None),
            in_flight: Arc::new(AtomicBool::new(false)),
            abandoned: AtomicBool::new(false),
            waiting: Mutex::default(),
            next_caller: AtomicU64::new(0),
        }
    }

    fn unavailable(reason: &str) -> SecretError {
        SecretError::Keychain(keyring::Error::NoStorageAccess(Box::new(
            std::io::Error::new(std::io::ErrorKind::TimedOut, reason.to_string()),
        )))
    }

    fn cooling_down(&self) -> bool {
        let mut until = self
            .unavailable_until
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match *until {
            Some(deadline) if Instant::now() < deadline => true,
            Some(_) => {
                *until = None;
                false
            }
            None => false,
        }
    }

    fn start_cooldown(&self) {
        *self
            .unavailable_until
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some(Instant::now() + self.retry_after);
    }

    /// Marks a call as running, after those that wait already. False when the running one is stuck,
    /// or did not end within the time limit.
    fn take_turn(&self) -> bool {
        let waiting = || {
            self.waiting
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        };
        let caller = self.next_caller.fetch_add(1, Ordering::SeqCst);
        waiting().push_back(caller);
        let deadline = Instant::now() + self.timeout;
        let taken = loop {
            let next = waiting().front() == Some(&caller);
            if next
                && self
                    .in_flight
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok()
            {
                self.abandoned.store(false, Ordering::SeqCst);
                break true;
            }
            if self.abandoned.load(Ordering::SeqCst) || Instant::now() >= deadline {
                break false;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        waiting().retain(|other| *other != caller);
        taken
    }

    fn run<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn SecretStore) -> Result<T, SecretError> + Send + 'static,
    ) -> Result<T, SecretError> {
        if self.cooling_down() {
            return Err(Self::unavailable(
                "the OS keychain did not answer recently; not asking again yet",
            ));
        }
        // One call at a time: a previous call still stuck in the keychain means it is still not
        // answering, so fail and keep waiting out the cooldown.
        if !self.take_turn() {
            self.start_cooldown();
            return Err(Self::unavailable(
                "an earlier OS keychain call has not returned",
            ));
        }
        let (send, receive) = mpsc::channel();
        let inner = Arc::clone(&self.inner);
        let guard = InFlight(Arc::clone(&self.in_flight));
        let spawned = std::thread::Builder::new()
            .name("keychain-call".into())
            .spawn(move || {
                // Clear the in-flight flag before answering, so the caller's next call cannot
                // find it still set. A panic in `call` drops the guard on the way out.
                let result = call(inner.as_ref());
                drop(guard);
                // The receiver is gone when the caller gave up; the late answer is dropped.
                let _ = send.send(result);
            });
        if spawned.is_err() {
            // The closure, and the guard in it, was dropped, which cleared the flag.
            return Err(Self::unavailable(
                "could not start a thread for the keychain call",
            ));
        }
        match receive.recv_timeout(self.timeout) {
            Ok(result) => result,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.abandoned.store(true, Ordering::SeqCst);
                self.start_cooldown();
                tracing::warn!(
                    timeout = ?self.timeout,
                    "the OS keychain did not answer in time; treating it as unavailable"
                );
                Err(Self::unavailable("the OS keychain did not answer in time"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                Err(Self::unavailable("the OS keychain call failed"))
            }
        }
    }
}

impl Sealed for BoundedSecrets {}

impl SecretStore for BoundedSecrets {
    fn load_raw(&self, name: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
        let name = name.clone();
        self.run(move |store| store.load_raw(&name, &Unguarded::new()))
    }

    fn store_raw(&self, name: &SecretName, value: &str, _: &Unguarded) -> Result<(), SecretError> {
        let (name, value) = (name.clone(), value.to_string());
        self.run(move |store| store.store_raw(&name, &value, &Unguarded::new()))
    }

    fn delete_raw(&self, name: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
        let name = name.clone();
        self.run(move |store| store.delete_raw(&name, &Unguarded::new()))
    }

    fn read_only(&self) -> bool {
        self.inner.read_only()
    }

    fn stored_names(&self) -> Result<Option<Vec<SecretName>>, SecretError> {
        self.run(|store| store.stored_names())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Blocks every call until released, counting the calls that reached it.
    #[derive(Debug)]
    struct BlockingSecrets {
        calls: AtomicUsize,
        gate: Mutex<mpsc::Receiver<()>>,
    }

    impl Sealed for BlockingSecrets {}

    impl BlockingSecrets {
        fn wait(&self) {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = self.gate.lock().unwrap().recv();
        }
    }

    impl SecretStore for BlockingSecrets {
        fn load_raw(&self, _: &SecretName, _: &Unguarded) -> Result<Option<String>, SecretError> {
            self.wait();
            Ok(None)
        }
        fn store_raw(&self, _: &SecretName, _: &str, _: &Unguarded) -> Result<(), SecretError> {
            self.wait();
            Ok(())
        }
        fn delete_raw(&self, _: &SecretName, _: &Unguarded) -> Result<bool, SecretError> {
            self.wait();
            Ok(false)
        }
    }

    fn blocking() -> (Arc<BlockingSecrets>, mpsc::Sender<()>) {
        let (release, gate) = mpsc::channel();
        let store = Arc::new(BlockingSecrets {
            calls: AtomicUsize::new(0),
            gate: Mutex::new(gate),
        });
        (store, release)
    }

    fn name() -> SecretName {
        SecretName::internal("imperium.test-secret")
    }

    #[test]
    fn a_blocked_call_times_out_as_unavailable_for_every_operation() {
        for operation in 0..3 {
            let (store, release) = blocking();
            let bounded = BoundedSecrets::with_limits(
                store.clone(),
                Duration::from_millis(50),
                Duration::ZERO,
            );
            let started = Instant::now();
            let error = match operation {
                0 => bounded.load(&name()).unwrap_err(),
                1 => bounded.store(&name(), "v").unwrap_err(),
                _ => bounded.delete(&name()).unwrap_err(),
            };
            assert!(started.elapsed() < Duration::from_secs(5));
            assert!(error.is_keychain_unavailable(), "{error}");
            assert_eq!(store.calls.load(Ordering::SeqCst), 1);
            drop(release);
        }
    }

    #[test]
    fn a_stuck_call_is_never_joined_by_a_second_until_it_returns() {
        let (store, release) = blocking();
        // No cooldown, so only the in-flight guard can keep later calls from the backend.
        let bounded =
            BoundedSecrets::with_limits(store.clone(), Duration::from_millis(50), Duration::ZERO);
        for _ in 0..5 {
            assert!(bounded.load(&name()).unwrap_err().is_keychain_unavailable());
        }
        assert_eq!(store.calls.load(Ordering::SeqCst), 1);
        // Release the stuck call; once its thread ends the next call reaches the backend again.
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while bounded.in_flight.load(Ordering::SeqCst) {
            assert!(Instant::now() < deadline, "the stuck call never finished");
            std::thread::sleep(Duration::from_millis(5));
        }
        release.send(()).unwrap();
        assert_eq!(bounded.load(&name()).unwrap(), None);
        assert_eq!(store.calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_timed_out_store_fails_fast_during_the_cooldown() {
        let (store, release) = blocking();
        let bounded = BoundedSecrets::with_limits(
            store.clone(),
            Duration::from_millis(50),
            Duration::from_millis(300),
        );
        assert!(bounded.load(&name()).unwrap_err().is_keychain_unavailable());
        // Within the cooldown: unavailable at once, and the backend is not asked.
        let started = Instant::now();
        assert!(bounded.load(&name()).unwrap_err().is_keychain_unavailable());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(store.calls.load(Ordering::SeqCst), 1);
        // After it, with the first call still stuck: unavailable, and still one backend call.
        std::thread::sleep(Duration::from_millis(350));
        assert!(bounded.load(&name()).unwrap_err().is_keychain_unavailable());
        assert_eq!(store.calls.load(Ordering::SeqCst), 1);
        drop(release);
    }

    #[test]
    fn back_to_back_calls_on_a_healthy_store_never_see_a_stale_in_flight_flag() {
        let bounded = BoundedSecrets::new(Arc::new(MemorySecrets::default()));
        for round in 0..10_000 {
            bounded
                .store(&name(), "value")
                .unwrap_or_else(|e| panic!("store {round}: {e}"));
            let loaded = bounded
                .load(&name())
                .unwrap_or_else(|e| panic!("load {round}: {e}"));
            assert_eq!(loaded.as_deref(), Some("value"));
        }
    }

    /// Calls from several threads (a session that opens while older entries are moved) wait for
    /// each other instead of reporting a keychain that answers as unavailable.
    #[test]
    fn calls_at_the_same_time_wait_their_turn() {
        let slow = crate::LimitedSecrets::new(10).with_delay(Duration::from_millis(5));
        let bounded = BoundedSecrets::new(Arc::new(slow));
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..10 {
                        assert_eq!(bounded.load(&name()).unwrap(), None);
                    }
                });
            }
        });
    }

    #[test]
    fn a_store_that_answers_passes_through() {
        let bounded = BoundedSecrets::new(Arc::new(MemorySecrets::default()));
        bounded.store(&name(), "value").unwrap();
        assert_eq!(bounded.load(&name()).unwrap().as_deref(), Some("value"));
        assert!(bounded.delete(&name()).unwrap());
        assert_eq!(bounded.load(&name()).unwrap(), None);
    }
}
