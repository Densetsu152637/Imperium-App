//! The unit's process supervision and shared state.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use tokio::process::Child;

use super::*;

/// What the supervisor and [`Unit::usage`] share: peaks and the first limit that stopped it.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    limited: Mutex<Option<(Limit, u64)>>,
    pub(crate) stopped: AtomicBool,
    pub(crate) peak_memory: AtomicU64,
    pub(crate) peak_processes: AtomicU32,
    pub(crate) peak_tasks: AtomicU32,
    pub(crate) memory: AtomicU64,
    pub(crate) processes: AtomicU32,
    pub(crate) tasks: AtomicU32,
}

impl Shared {
    /// Records `limit` as the reason the unit stops, unless one is already recorded.
    pub(crate) fn limit(&self, limit: Limit, value: u64) {
        let mut slot = self
            .limited
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some((limit, value));
        }
    }

    pub(crate) fn limited(&self) -> Option<(Limit, u64)> {
        *self
            .limited
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records a sample: current values and their peaks.
    pub(crate) fn sample(&self, memory: u64, processes: u32, tasks: u32) {
        self.memory.store(memory, Ordering::Relaxed);
        self.processes.store(processes, Ordering::Relaxed);
        self.tasks.store(tasks, Ordering::Relaxed);
        self.peak_memory.fetch_max(memory, Ordering::Relaxed);
        self.peak_processes.fetch_max(processes, Ordering::Relaxed);
        self.peak_tasks.fetch_max(tasks, Ordering::Relaxed);
    }
}

/// Whether a unit's whole tree is known to be gone. It outlives the unit, so an owner whose tree
/// could not be confirmed empty when supervision ended (a process it could not read, an exit still
/// under way) can ask again later instead of taking the first answer as final.
#[derive(Clone, Default)]
pub struct TreeExit(Arc<Mutex<TreeState>>);

#[derive(Default)]
enum TreeState {
    #[default]
    Supervised,
    /// Supervision ended without proof; the monitor still knows the tree's identities.
    Unconfirmed(Box<backend::Monitor>),
    Exited,
}

impl fmt::Debug for TreeExit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TreeExit").finish_non_exhaustive()
    }
}

impl TreeExit {
    /// Whether the tree is confirmed empty. After an unconfirmed end this looks again, which
    /// reads the process table: call it off the async workers. It never signals anything.
    #[must_use]
    pub fn confirmed(&self) -> bool {
        let mut state = self.state();
        if let TreeState::Unconfirmed(monitor) = &mut *state
            && confirmed_empty(monitor)
        {
            *state = TreeState::Exited;
        }
        matches!(*state, TreeState::Exited)
    }

    fn end(&self, mut monitor: backend::Monitor) {
        let ended = if confirmed_empty(&mut monitor) {
            TreeState::Exited
        } else {
            // Its event watch belongs to the runtime that supervised the unit.
            #[cfg(target_os = "linux")]
            monitor.detach();
            TreeState::Unconfirmed(Box::new(monitor))
        };
        *self.state() = ended;
    }

    fn state(&self) -> std::sync::MutexGuard<'_, TreeState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Whether the backend proves that nothing of the unit is left.
fn confirmed_empty(monitor: &mut backend::Monitor) -> bool {
    #[cfg(unix)]
    {
        monitor.confirmed_empty()
    }
    // The job counts its own processes.
    #[cfg(windows)]
    {
        !monitor.alive()
    }
}

/// Watches one unit until nothing of it runs, enforces what the OS leaves to the daemon, reports
/// the main process's ending and then the whole tree's, and stops what is left when the unit is
/// stopped or dropped.
///
/// The backend's `Monitor` offers: `interval` (how often `check` samples), `check` (a limit the
/// unit is past, or `Unmeasured`, which is then enforced), `changed` (resolves when the OS says
/// something changed, inotify; never where it cannot), `kill` (stop the tree while its main
/// process is unreaped), `after_exit` (the limit the OS's counters show ended the main process),
/// `alive` (whether any process of the unit is left) and `kill_remaining` (stop what is left
/// after the main process is reaped, and clean up).
pub(super) async fn supervise(
    mut child: Child,
    os: Arc<backend::UnitOs>,
    mut monitor: backend::Monitor,
    tree_exit: TreeExit,
    mut stop_rx: mpsc::UnboundedReceiver<()>,
    ended_tx: watch::Sender<Option<Ending>>,
    finished_tx: watch::Sender<Option<Ending>>,
) {
    let shared = &os.shared;
    let mut tick = tokio::time::interval(monitor.interval());
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut dropped = false;
    let status = loop {
        tokio::select! {
            status = child.wait() => break status,
            request = stop_rx.recv(), if !dropped => {
                dropped = request.is_none();
                shared.stopped.store(true, Ordering::SeqCst);
                // The main process is not reaped (its wait has not completed), so its process
                // group id is still its own.
                monitor.kill();
            }
            () = monitor.changed() => {
                if let Some((limit, value)) = monitor.check() {
                    shared.limit(limit, value);
                    monitor.kill();
                }
            }
            _ = tick.tick() => {
                if let Some((limit, value)) = monitor.check() {
                    shared.limit(limit, value);
                    monitor.kill();
                }
            }
        }
    };
    if let Some((limit, value)) = monitor.after_exit() {
        shared.limit(limit, value);
    }
    let status = status.unwrap_or_else(|_| exit_status_unknown());
    let _ = ended_tx.send(Some(ending_of(shared, &os.usage(), status)));
    // Descendants stay in the unit and under its caps until none is left, a cap stops
    // them, or the unit is stopped or dropped.
    while !dropped && !shared.stopped.load(Ordering::SeqCst) && shared.limited().is_none() {
        if !monitor.alive() {
            break;
        }
        tokio::select! {
            request = stop_rx.recv() => {
                dropped = request.is_none();
                shared.stopped.store(true, Ordering::SeqCst);
            }
            () = monitor.changed() => {
                if let Some((limit, value)) = monitor.check() {
                    shared.limit(limit, value);
                }
            }
            _ = tick.tick() => {
                if let Some((limit, value)) = monitor.check() {
                    shared.limit(limit, value);
                }
            }
        }
    }
    monitor.kill_remaining().await;
    tree_exit.end(monitor);
    let _ = finished_tx.send(Some(ending_of(shared, &os.usage(), status)));
}

/// The ending the shared state and `status` describe.
fn ending_of(shared: &Shared, usage: &Usage, status: ExitStatus) -> Ending {
    match shared.limited() {
        Some((limit, value)) => Ending::Limited {
            limit,
            value,
            peak: if limit.is_memory() {
                usage.peak_memory_bytes
            } else if limit == Limit::Tasks {
                u64::from(usage.peak_tasks.unwrap_or(usage.peak_processes))
            } else {
                u64::from(usage.peak_processes)
            },
        },
        None if shared.stopped.load(Ordering::SeqCst) => Ending::Stopped(status),
        None => Ending::Exited(status),
    }
}
