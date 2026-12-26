//! Owns a profile until the browser's whole tree has stopped, independent of Tokio shutdown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::launch::Process;

/// The longest wait for a stopped browser's tree to be gone; it ends as soon as that is confirmed.
/// On Windows the GPU and renderer processes hold on for up to about 20 s after they are told to
/// end when the machine is loaded, and refusing the profile for that would be worse than waiting.
const STOP_WAIT: Duration = Duration::from_secs(if cfg!(windows) { 30 } else { 5 });
/// The first and the longest pause between two looks at a stopping tree. A look can read the
/// process table.
const POLL: Duration = Duration::from_millis(10);
const MAX_POLL: Duration = Duration::from_millis(200);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Waiters share a result even when the request that scheduled cleanup is cancelled.
#[derive(Clone)]
pub(crate) struct Ticket {
    result: watch::Receiver<Option<bool>>,
    /// What a retirement still holds: until its end is confirmed the next start asks again.
    held: Held,
}

type Held = Arc<Mutex<Option<Retained>>>;

/// A stopped browser whose tree is not confirmed gone, and the profile kept for that reason.
struct Retained {
    path: PathBuf,
    remove: bool,
    /// Owns the process. Reads its state only: nothing here is stopped on a guess.
    exited: Box<dyn Fn() -> bool + Send>,
    done: watch::Sender<Option<bool>>,
}

impl Ticket {
    fn new() -> (watch::Sender<Option<bool>>, Self) {
        let (sender, result) = watch::channel(None);
        let held = Held::default();
        (sender, Self { result, held })
    }

    #[cfg(test)]
    pub(super) fn pending() -> (watch::Sender<Option<bool>>, Self) {
        Self::new()
    }

    /// The result so far; `None` while the work goes on.
    fn result(&self) -> Option<bool> {
        *self.result.borrow()
    }

    pub(crate) async fn wait(mut self) -> bool {
        self.result
            .wait_for(Option::is_some)
            .await
            .is_ok_and(|result| *result == Some(true))
    }

    /// Looks once more, off the runtime, at a browser whose exit was not confirmed. Waiters see
    /// the new result; without anything held the old one stands.
    fn recheck(&self) {
        if self.result() != Some(false) {
            return;
        }
        match &*locked(&self.held) {
            Some(retained) => retained.done.send_replace(None),
            None => return,
        };
        settle_in_background(Arc::clone(&self.held), Duration::ZERO);
    }
}

/// Settles what `held` keeps, waiting up to `limit` for the browser's tree to be gone.
fn settle_in_background(held: Held, limit: Duration) {
    let worker = Arc::clone(&held);
    let started = std::thread::Builder::new()
        .name("imperium-browser-cleanup".into())
        .spawn(move || {
            let mut slot = locked(&worker);
            let Some(retained) = slot.as_ref() else {
                return;
            };
            let released = finish_profile(&retained.path, retained.remove, limit, &retained.exited);
            let done = retained.done.clone();
            if released {
                *slot = None;
            }
            drop(slot);
            done.send_replace(Some(released));
        });
    if let Err(error) = started {
        tracing::warn!(%error, "could not start browser cleanup");
        if let Some(retained) = &*locked(&held) {
            retained.done.send_replace(Some(false));
        }
    }
}

#[derive(Default)]
pub(super) struct Retirements(Mutex<HashMap<PathBuf, Ticket>>);

impl Retirements {
    pub(super) fn record(&self, path: &Path, ticket: Ticket) {
        let mut by_path = locked(&self.0);
        by_path.retain(|_, ticket| ticket.result() != Some(true));
        by_path.insert(path.to_path_buf(), ticket);
    }

    pub(super) fn pending(&self, path: &Path) -> bool {
        locked(&self.0)
            .get(path)
            .is_some_and(|ticket| ticket.result() != Some(true))
    }

    /// Whether the profile at `path` is free. A browser that was not confirmed gone earlier may
    /// be by now, so every start looks again, at the other kept profiles too.
    pub(super) async fn ready(&self, path: &Path) -> bool {
        let previous = {
            let by_path = locked(&self.0);
            by_path.values().for_each(Ticket::recheck);
            by_path.get(path).cloned()
        };
        match previous {
            Some(ticket) => ticket.wait().await,
            None => true,
        }
    }

    /// Drains retirement work that may already have been detached from the host list.
    pub(super) async fn settle(&self) {
        let tickets: Vec<_> = locked(&self.0).values().cloned().collect();
        futures_util::future::join_all(tickets.into_iter().map(Ticket::wait)).await;
    }

    pub(super) async fn remove(&self, path: PathBuf) {
        let lifetime = Lifetime::new(path, true);
        self.record(lifetime.path(), lifetime.ticket());
        lifetime.retire().wait().await;
    }
}

/// The process and the profile it can write into, including while startup is still awaiting CDP.
pub(super) struct Lifetime {
    path: PathBuf,
    remove: bool,
    owned: Mutex<Option<Owned>>,
    ticket: Ticket,
}

struct Owned {
    process: Option<Process>,
    done: watch::Sender<Option<bool>>,
}

impl Lifetime {
    pub(super) fn new(path: PathBuf, remove: bool) -> Self {
        let (done, ticket) = Ticket::new();
        Self {
            path,
            remove,
            owned: Mutex::new(Some(Owned {
                process: None,
                done,
            })),
            ticket,
        }
    }

    pub(super) fn ticket(&self) -> Ticket {
        self.ticket.clone()
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn attach(&mut self, process: Option<Process>) {
        let owned = self.owned.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(owned) = owned {
            owned.process = process;
        }
    }

    pub(super) fn id(&self) -> Option<u32> {
        locked(&self.owned).as_ref()?.process.as_ref()?.id()
    }

    pub(super) fn exited(&self) -> Option<String> {
        locked(&self.owned).as_mut()?.process.as_mut()?.exited()
    }

    pub(super) fn retire(&self) -> Ticket {
        if let Some(Owned { mut process, done }) = locked(&self.owned).take() {
            if let Some(process) = &mut process {
                process.stop();
            }
            *locked(&self.ticket.held) = Some(Retained {
                path: self.path.clone(),
                remove: self.remove,
                exited: Box::new(move || process.as_ref().is_none_or(Process::tree_exited)),
                done,
            });
            // Neither aborting an async waiter nor shutting down its runtime cancels this.
            settle_in_background(Arc::clone(&self.ticket.held), STOP_WAIT);
        }
        self.ticket()
    }
}

impl Drop for Lifetime {
    fn drop(&mut self) {
        self.retire();
    }
}

fn finish_profile(path: &Path, remove: bool, limit: Duration, exited: impl Fn() -> bool) -> bool {
    if !wait_until_exit(exited, limit) {
        tracing::warn!(folder = %path.display(), "browser exit unconfirmed; keeping its profile");
        return false;
    }
    if remove {
        remove_profile_dir(path);
    }
    true
}

fn wait_until_exit(exited: impl Fn() -> bool, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    let mut pause = POLL;
    loop {
        if exited() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(MAX_POLL);
    }
}

/// Removes a folder once the browser has stopped or there was never a process for it.
pub(super) fn remove_profile_dir(folder: &Path) {
    for _ in 0..20 {
        if std::fs::remove_dir_all(folder).is_ok() || !folder.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    tracing::warn!(folder = %folder.display(), "could not remove a browser profile");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn the_wait_is_off_runtime_and_survives_a_cancelled_waiter() {
        let root = tempfile::tempdir().unwrap();
        let (release, held) = std::sync::mpsc::sync_channel(1);
        let ticket = retained(root.path(), move || {
            held.recv_timeout(Duration::from_secs(2)).is_ok()
        });
        settle_in_background(Arc::clone(&ticket.held), Duration::ZERO);
        let waiter = tokio::spawn(ticket.clone().wait());
        tokio::task::yield_now().await;
        waiter.abort();
        assert!(waiter.await.unwrap_err().is_cancelled());
        assert_eq!(ticket.result(), None);
        release.try_send(()).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), ticket.wait())
                .await
                .unwrap()
        );
    }

    /// A profile that is kept for a browser which `exited` answers for.
    fn retained(path: &Path, exited: impl Fn() -> bool + Send + 'static) -> Ticket {
        let (done, ticket) = Ticket::new();
        *locked(&ticket.held) = Some(Retained {
            path: path.to_path_buf(),
            remove: false,
            exited: Box::new(exited),
            done,
        });
        ticket
    }

    #[tokio::test]
    async fn an_unconfirmed_exit_is_looked_at_again_by_the_next_start() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let root = tempfile::tempdir().unwrap();
        let gone = Arc::new(AtomicBool::new(false));
        let ticket = {
            let gone = Arc::clone(&gone);
            retained(root.path(), move || gone.load(Ordering::SeqCst))
        };
        settle_in_background(Arc::clone(&ticket.held), Duration::ZERO);
        let retirements = Retirements::default();
        retirements.record(root.path(), ticket);
        let ready = || async {
            tokio::time::timeout(Duration::from_secs(5), retirements.ready(root.path()))
                .await
                .unwrap()
        };
        assert!(!ready().await);
        assert!(!ready().await, "still running: the profile stays locked");
        assert!(retirements.pending(root.path()));
        gone.store(true, Ordering::SeqCst);
        assert!(ready().await, "the next start finds it gone");
        assert!(!retirements.pending(root.path()));
    }

    #[test]
    fn a_finished_backend_wait_with_a_remaining_member_retains_the_profile() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let outstanding_members = 1;
        assert!(!finish_profile(
            &profile,
            true,
            Duration::ZERO,
            || outstanding_members == 0
        ));
        assert!(profile.is_dir());
        assert!(finish_profile(&profile, true, Duration::ZERO, || true));
        assert!(!profile.exists());
    }

    #[tokio::test]
    async fn explicit_retirement_and_drop_share_one_completion() {
        let root = tempfile::tempdir().unwrap();
        let profile = root.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        let lifetime = Lifetime::new(profile.clone(), true);
        let first = lifetime.retire();
        let second = lifetime.retire();
        drop(lifetime);
        let settled = tokio::time::timeout(Duration::from_secs(2), async {
            first.wait().await && second.wait().await
        });
        assert!(settled.await.unwrap());
        assert!(!profile.exists());
    }
}
