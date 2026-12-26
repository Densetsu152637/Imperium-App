//! Units for a process another mechanism started (a terminal's shell or supervisor on a PTY).
//!
//! [`Limits::adopt`](crate::Limits::adopt) puts the running process in a unit, as soon as
//! possible after its spawn. The unit of the `terminal` class has no caps (S2): it provides the
//! stop (kill-on-close, the whole tree) and the usage reading, and it sits outside the total
//! and every session. [`Adopted::set_caps`] gives it the caps of a `command` where it is (R7:
//! nothing is moved), for a terminal reached from outside the desktop gate (L13); from then on
//! it counts in its session's aggregate and is a candidate for the watchdog.
//!
//! The owner does not need an async runtime: where the OS does not enforce a cap on its own
//! (macOS, the Linux fallback) a small thread polls the unit once it has caps.

use std::{
    fmt,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

use crate::{Caps, Class, Limit, LimitError, LiveUnit, Usage, backend};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Adopted units are numbered apart from spawned ones, by their process id.
fn adopted_id(pid: u32) -> u64 {
    (1 << 63) | u64::from(pid)
}

pub(crate) struct Inner {
    pid: u32,
    class: Class,
    session: Option<String>,
    label: String,
    os: Arc<backend::UnitOs>,
    /// Whether the unit has caps (a `command`-class switch happened).
    capped: AtomicBool,
    /// Tells the poll thread to end.
    done: Arc<AtomicBool>,
    poll: Mutex<Option<JoinHandle<()>>>,
}

impl Inner {
    pub(crate) fn new(
        pid: u32,
        class: Class,
        session: Option<String>,
        label: String,
        caps: Caps,
        os: Arc<backend::UnitOs>,
    ) -> Arc<Self> {
        let inner = Arc::new(Self {
            pid,
            class,
            session,
            label,
            os,
            capped: AtomicBool::new(false),
            done: Arc::new(AtomicBool::new(false)),
            poll: Mutex::new(None),
        });
        if caps != Caps::default() {
            inner.capped.store(true, Ordering::SeqCst);
            inner.start_poll();
        }
        inner
    }

    pub(crate) fn session(&self) -> Option<&str> {
        self.session.as_deref()
    }

    pub(crate) fn is_capped(&self) -> bool {
        self.capped.load(Ordering::SeqCst)
    }

    /// The watchdog's view of this unit, when it has caps and was not stopped.
    pub(crate) fn live(&self) -> Option<LiveUnit> {
        if !self.is_capped() || self.os.shared.stopped.load(Ordering::SeqCst) {
            return None;
        }
        let usage = self.os.usage();
        Some(LiveUnit {
            id: adopted_id(self.pid),
            class: self.class,
            session: self.session.clone(),
            label: self.label.clone(),
            usage,
            memory_cap_bytes: None,
            // An agent's terminal outlives the call that made it.
            background: true,
            lingering: false,
        })
    }

    pub(crate) fn id(&self) -> u64 {
        adopted_id(self.pid)
    }

    pub(crate) fn stop_unit(&self) {
        self.stop();
    }

    fn start_poll(&self) {
        let mut slot = lock(&self.poll);
        if slot.is_some() {
            return;
        }
        let os = Arc::clone(&self.os);
        let done = Arc::clone(&self.done);
        let thread = std::thread::Builder::new()
            .name("imperium-limits-adopted".to_owned())
            .spawn(move || {
                let mut monitor = os.monitor();
                let interval = monitor.interval();
                let mut stopped = false;
                while !done.load(Ordering::SeqCst) {
                    if !stopped && let Some((limit, value)) = monitor.check() {
                        os.shared.limit(limit, value);
                        monitor.kill();
                        stopped = true;
                    }
                    if !monitor.alive() {
                        break;
                    }
                    std::thread::park_timeout(interval);
                }
            });
        // Without the thread a mechanism that needs a poll cannot enforce; the job and the
        // cgroup still do.
        *slot = thread.ok();
    }

    fn stop(&self) {
        self.os.shared.stopped.store(true, Ordering::SeqCst);
        self.os.monitor().kill();
    }

    fn end(&self) {
        self.done.store(true, Ordering::SeqCst);
        self.stop();
        // The thread ends within one interval and holds no lock the caller needs.
        let thread = lock(&self.poll).take();
        if let Some(thread) = thread
            && thread.thread().id() != std::thread::current().id()
        {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// A process adopted into a unit. Dropping it ends everything left in the unit.
pub struct Adopted {
    pub(crate) inner: Arc<Inner>,
}

impl fmt::Debug for Adopted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Adopted")
            .field("pid", &self.inner.pid)
            .field("class", &self.inner.class)
            .field("capped", &self.inner.is_capped())
            .finish_non_exhaustive()
    }
}

impl Adopted {
    /// The adopted process's id.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.inner.pid
    }

    /// A handle that outlives no ownership: the daemon's accounting and the watchdog use it.
    #[must_use]
    pub fn handle(&self) -> AdoptedHandle {
        AdoptedHandle(Arc::clone(&self.inner))
    }

    /// Current and peak use of the whole tree.
    #[must_use]
    pub fn usage(&self) -> Usage {
        self.inner.os.usage()
    }

    /// The names of the processes in the unit now.
    #[must_use]
    pub fn process_names(&self) -> Vec<String> {
        self.inner.os.process_names()
    }

    /// Ends every process in the unit (a job's termination; `cgroup.kill` or the walk).
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// The limit that stopped the unit, once one has.
    #[must_use]
    pub fn limited(&self) -> Option<(Limit, u64)> {
        self.inner.os.shared.limited()
    }

    /// Whether every process of a browser's job is shown to be gone (see [`Job::exited`]); reads
    /// the process list, so call it off the async workers.
    ///
    /// [`Job::exited`]: crate::windows::Job::exited
    #[cfg(windows)]
    #[must_use]
    pub fn tree_exited(&self) -> bool {
        self.inner.os.job().exited()
    }

    /// Whether the unit has caps: `false` for a gated terminal (S2), which the session
    /// aggregate and the watchdog never count, `true` once [`Adopted::set_caps`] ran.
    #[must_use]
    pub fn is_capped(&self) -> bool {
        self.inner.is_capped()
    }

    /// Sets the unit's caps where it is, the L13 switch of a terminal reached from outside the
    /// gate to the `command` class. It stays capped until it is closed.
    ///
    /// # Errors
    /// When the job or cgroup refuses the caps. The unit keeps what it had.
    pub fn set_caps(&self, caps: Caps) -> Result<(), LimitError> {
        self.inner.os.set_caps(caps)?;
        self.inner.capped.store(true, Ordering::SeqCst);
        self.inner.start_poll();
        Ok(())
    }
}

impl Drop for Adopted {
    fn drop(&mut self) {
        self.inner.end();
    }
}

/// A cloneable view of an [`Adopted`] unit: usage and stop, no ownership.
#[derive(Clone)]
pub struct AdoptedHandle(pub(crate) Arc<Inner>);

impl fmt::Debug for AdoptedHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdoptedHandle")
            .field("pid", &self.0.pid)
            .finish_non_exhaustive()
    }
}

impl AdoptedHandle {
    #[must_use]
    pub fn id(&self) -> u32 {
        self.0.pid
    }

    #[must_use]
    pub fn class(&self) -> Class {
        self.0.class
    }

    #[must_use]
    pub fn label(&self) -> &str {
        &self.0.label
    }

    #[must_use]
    pub fn session(&self) -> Option<&str> {
        self.0.session()
    }

    #[must_use]
    pub fn is_capped(&self) -> bool {
        self.0.is_capped()
    }

    #[must_use]
    pub fn usage(&self) -> Usage {
        self.0.os.usage()
    }

    pub fn stop(&self) {
        self.0.stop();
    }
}
