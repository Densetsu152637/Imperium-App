//! Runs a shell on a pseudo terminal on Linux, macOS and Windows, with no knowledge of sessions
//! or the protocol.
//!
//! [`Pty::spawn`] starts the program on a PTY (`openpty` on Unix, ConPTY on Windows) from one
//! dedicated spawner thread. A reader thread fills a 1 MiB ring of output addressed by a running
//! byte offset ([`Replay`]) and calls subscribers; [`Pty::write`] hands input to a writer thread
//! through a bounded queue and never blocks the caller; [`Pty::end`] ends the shell, its
//! background jobs and everything they started: on Unix by session, on Linux
//! through the per-terminal [`supervisor`], on Windows through a Job Object and a walk of the
//! process tree.
//!
//! `portable-pty` 0.9.0 closes every descriptor above 2 in the child before `exec`
//! (`close_random_fds`), resets the common signals to their defaults, makes the child a session
//! leader with the PTY as its controlling terminal, and passes argv to the program unchanged
//! (`arg0` is `argv[0]`, no shell wrapping, no login rewriting for an explicit program).
//! Its environment starts as the parent's copy and `SHELL` is always set; so the spawn clears it and
//! passes [`Spec::env`] as the whole environment. A missing working folder falls back to
//! `$HOME` silently, so [`Pty::spawn`] checks the folder itself.

#![warn(unreachable_pub, missing_docs)]

#[cfg(unix)]
mod freeze;
mod io;
#[cfg(windows)]
#[allow(unsafe_code)]
pub mod known_folder;
mod launch;
mod ring;
mod spawner;
#[cfg(target_os = "linux")]
pub mod supervisor;
#[cfg(unix)]
mod sweep;
mod terminate;
mod types;

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use imperium_limits::{Adopted, AdoptedHandle, Caps, LimitError};
use portable_pty::PtySize;

use io::{DRAIN_WAIT, Shared, WriteQueue, lock, read_loop, write_loop};
use launch::{Launched, PtyChild, launch};
#[cfg(windows)]
use terminate::close_master;
use terminate::{Master, Terminator};

#[cfg(feature = "test-support")]
pub use launch::force_missing_syscall;
pub use ring::{RING_CAPACITY, Replay, Ring};
pub(crate) use types::Callback;
pub use types::{
    DaemonRef, Event, Exit, SpawnError, Spec, SubscriptionId, Supervisor, UnitRequest, WriteError,
};

/// Input queued for the shell, in bytes; a write that would pass it fails.
pub const WRITE_QUEUE_CAPACITY: usize = 1024 * 1024;

/// A shell on a pseudo terminal.
pub struct Pty {
    shared: Arc<Shared>,
    queue: Arc<WriteQueue>,
    master: Master,
    terminator: Mutex<Option<Terminator>>,
    pid: Option<u32>,
    unit: Option<Arc<Adopted>>,
}

impl std::fmt::Debug for Pty {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Pty")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl Pty {
    /// Starts the program on a new pseudo terminal. It blocks until the child is running (call it
    /// from a blocking thread in async code).
    pub fn spawn(spec: Spec) -> Result<Self, SpawnError> {
        let Launched {
            master,
            child,
            reader,
            writer,
            pid,
            unit,
            #[cfg(windows)]
            job,
            #[cfg(target_os = "linux")]
            pidfd,
        } = launch(spec)?;

        let shared = Arc::new(Shared::new());
        let queue = Arc::new(WriteQueue::default());
        let master: Master = Arc::new(Mutex::new(Some(master)));

        let terminator = Terminator {
            pid,
            #[cfg(any(target_os = "linux", windows))]
            shared: Arc::clone(&shared),
            master: Arc::clone(&master),
            #[cfg(target_os = "linux")]
            pidfd,
            #[cfg(windows)]
            job,
            unit: unit.clone(),
        };
        // A thread that cannot start (the host is out of tasks) must not leave the shell running
        // with nobody to end it: end it here, then refuse the terminal.
        let child = Arc::new(Mutex::new(Some(child)));
        if let Err(error) = start_threads(&shared, &queue, &master, &child, reader, writer) {
            end_unstarted(unit.as_deref(), &child, &shared, terminator);
            return Err(error);
        }
        Ok(Self {
            shared,
            queue,
            master,
            terminator: Mutex::new(Some(terminator)),
            pid,
            unit,
        })
    }

    /// The pid of the PTY's child: the supervisor on Linux, else the shell.
    pub fn pid(&self) -> Option<u32> {
        self.pid
    }

    /// The terminal's unit, when [`Spec::limits`] gave it one: the daemon's accounting and the
    /// watchdog's view of it.
    pub fn unit(&self) -> Option<AdoptedHandle> {
        self.unit.as_ref().map(|unit| unit.handle())
    }

    /// Gives the terminal the caps of a `command` where it is (L13): for a terminal created on,
    /// or typed into by, a connection that did not pass the desktop gate. It stays capped until
    /// it is closed. `Ok(false)` when the terminal has no unit.
    ///
    /// # Errors
    /// When the unit's job or cgroup refuses the caps.
    pub fn set_caps(&self, caps: Caps) -> Result<bool, LimitError> {
        match &self.unit {
            Some(unit) => unit.set_caps(caps).map(|()| true),
            None => Ok(false),
        }
    }

    /// Queues input for the shell. A full queue (1 MiB) is an error, never a wait.
    pub fn write(&self, input: &[u8]) -> Result<(), WriteError> {
        self.queue.push(input)
    }

    /// Tells the terminal its new size.
    pub fn resize(&self, cols: u16, rows: u16) -> std::io::Result<()> {
        let guard = lock(&self.master);
        let master = guard
            .as_ref()
            .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotConnected))?;
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| std::io::Error::other(error.to_string()))
    }

    /// The output from `from` on (see [`Replay`]).
    pub fn replay(&self, from: u64) -> Replay {
        lock(&self.shared.state).ring.replay(from)
    }

    /// The `seq` the next byte of output will get.
    pub fn end_seq(&self) -> u64 {
        lock(&self.shared.state).ring.end()
    }

    /// Replays the output from `from` and then delivers new output and the exit to `callback`,
    /// with nothing missed or doubled in between. The callback runs on the reader thread: it must
    /// not block, and a panic in it is caught and dropped.
    ///
    /// The third value is the exit, **only if it was already announced to the earlier
    /// subscribers**: such a subscriber would never get an [`Event::Exited`], so it is handed the
    /// exit here, under the same lock. If the shell has ended but the announcement is still
    /// pending (the reader is draining, up to a second), the callback gets the event instead. A
    /// callback is **not registered** once the exit was announced: nothing more will come, and
    /// the returned [`SubscriptionId`] then names nothing.
    pub fn subscribe(
        &self,
        from: u64,
        callback: impl Fn(Event<'_>) + Send + Sync + 'static,
    ) -> (SubscriptionId, Replay, Option<Exit>) {
        let callback: Arc<Callback> = Arc::new(callback);
        let mut state = lock(&self.shared.state);
        let id = state.next_id;
        state.next_id += 1;
        let replay = state.ring.replay(from);
        let exit = if state.announced {
            state.exit.clone()
        } else {
            state.subscribers.push((id, callback));
            None
        };
        (SubscriptionId(id), replay, exit)
    }

    /// Stops a subscription. A callback that the reader thread has already begun to call may
    /// still run once after this returns.
    pub fn unsubscribe(&self, id: SubscriptionId) {
        lock(&self.shared.state)
            .subscribers
            .retain(|(found, _)| *found != id.0);
    }

    /// How the shell ended, if it has.
    pub fn exit(&self) -> Option<Exit> {
        lock(&self.shared.state).exit.clone()
    }

    /// Waits up to `timeout` for the shell to end.
    pub fn wait_exit(&self, timeout: Duration) -> Option<Exit> {
        self.shared.wait_exit(timeout)
    }

    /// Ends the shell, its background jobs and their children, and returns how the
    /// shell ended. It blocks for up to a few seconds; call it from a blocking thread.
    pub fn end(&self) -> Option<Exit> {
        let terminator = lock(&self.terminator).take();
        if let Some(terminator) = terminator {
            terminator.run();
        }
        self.queue.close();
        self.shared.wait_exit(Duration::from_secs(5))
    }
}

#[cfg(all(windows, feature = "test-support"))]
impl Pty {
    /// Test support: the pids in the terminal's Job Object (`None` once it is closed).
    pub fn job_process_ids(&self) -> Option<Vec<u32>> {
        let guard = lock(&self.terminator);
        let job = guard.as_ref()?.job.as_ref()?;
        let pids = job.query_process_id_list().ok()?;
        Some(
            pids.into_iter()
                .filter_map(|pid| u32::try_from(pid).ok())
                .collect(),
        )
    }

    /// Test support: closes the Job Object alone, with no walk of the process tree, to show that
    /// the job by itself ends what is in it.
    pub fn close_job_only(&self) {
        if let Some(terminator) = lock(&self.terminator).as_mut() {
            terminator.job = None;
        }
    }
}

impl Drop for Pty {
    /// A terminal that is dropped is ended, on a thread of its own so the drop does not block.
    fn drop(&mut self) {
        self.queue.close();
        let terminator = lock(&self.terminator).take();
        if let Some(terminator) = terminator {
            let _ = thread::Builder::new()
                .name("imperium-pty-end".into())
                .spawn(move || terminator.run());
        }
    }
}

fn thread_named(name: &str, work: impl FnOnce() + Send + 'static) -> Result<(), SpawnError> {
    thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(|_| ())
        .map_err(|error| SpawnError::Start(format!("could not start a thread: {error}")))
}

/// Starts the reader, writer and waiter threads of a terminal whose child is running.
fn start_threads(
    shared: &Arc<Shared>,
    queue: &Arc<WriteQueue>,
    master: &Master,
    child: &Arc<Mutex<Option<PtyChild>>>,
    reader: Box<dyn std::io::Read + Send>,
    writer: Box<dyn std::io::Write + Send>,
) -> Result<(), SpawnError> {
    let reading = Arc::clone(shared);
    thread_named("imperium-pty-reader", move || read_loop(reader, &reading))?;
    let writing = Arc::clone(queue);
    thread_named("imperium-pty-writer", move || write_loop(&writing, writer))?;
    let waiting = Arc::clone(shared);
    let child_for_waiter = Arc::clone(child);
    #[cfg(windows)]
    let waiting_master = Arc::clone(master);
    #[cfg(not(windows))]
    let _ = master;
    thread_named("imperium-pty-waiter", move || {
        let exit = match lock(&child_for_waiter).take().map(|mut child| child.wait()) {
            Some(Ok(status)) => Exit {
                code: status.exit_code(),
                signal: status.signal().map(str::to_owned),
            },
            _ => Exit {
                code: 1,
                signal: None,
            },
        };
        waiting.set_exit(exit.clone());
        // ConPTY's output only ends when the pseudo console closes.
        #[cfg(windows)]
        close_master(&waiting_master);
        waiting.wait_reader(DRAIN_WAIT);
        waiting.announce(&exit);
    })
}

/// Ends a terminal whose threads could not all start.
fn end_unstarted(
    unit: Option<&Adopted>,
    child: &Mutex<Option<PtyChild>>,
    shared: &Shared,
    terminator: Terminator,
) {
    // The unit's stop ends the whole tree at once; a child no waiter took is killed and
    // reaped here, so the end below does not wait for an exit nobody will report.
    if let Some(unit) = unit {
        unit.stop();
    }
    // With no unit, this kill takes the supervisor before it walks its descendants, so
    // what left the session (a `setsid` job) is left to the session sweep in `run`. A
    // terminal that could not start its threads is out of tasks, and a supervisor ending
    // its tree needs tasks of its own, so the kill comes first.
    if let Some(mut child) = lock(child).take() {
        let _ = child.kill();
        let _ = child.wait();
        shared.set_exit(Exit {
            code: 1,
            signal: None,
        });
    }
    terminator.run();
}
