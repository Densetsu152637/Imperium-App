//! Running a capped command to completion or supervising its process for an owner.

use std::sync::PoisonError;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

/// Leaves time to read output after the main process exits while its children close their pipes.
const DRAIN: Duration = Duration::from_secs(2);

/// What a finished command wrote and how it ended.
#[derive(Debug)]
pub struct CappedOutput {
    /// The exit code (`None`: a signal, a stop or a cap).
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Set when a cap stopped it: the text for the agent.
    pub limited: Option<String>,
    /// The names of the processes it started that were still running when it returned.
    pub leftovers: Vec<String>,
    /// The controls of what was left running (it is still in its unit, still capped).
    pub lingering: Option<UnitHandle>,
}

/// What a pipe has delivered so far, and the task still reading it.
struct Reader {
    bytes: Arc<Mutex<Vec<u8>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Reader {
    fn start(pipe: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>) -> Self {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&bytes);
        let task = tokio::spawn(async move {
            let Some(mut pipe) = pipe else { return };
            let mut chunk = vec![0u8; 8192];
            while let Ok(read) = pipe.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                sink.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(&chunk[..read]);
            }
        });
        Self { bytes, task }
    }

    /// Everything delivered, waiting up to `grace` for the pipe to close first (a process the
    /// command started may still hold it); the rest of what it writes is not read.
    async fn finish(self, grace: Duration) -> Vec<u8> {
        let Self { bytes, mut task } = self;
        if tokio::time::timeout(grace, &mut task).await.is_err() {
            task.abort();
        }
        std::mem::take(&mut *bytes.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Runs `command` to the end in a unit (when the daemon has caps for `spec`'s class) and
/// collects its output, writing `stdin` to it first when given. After the timeout the whole
/// tree is stopped. Processes the command leaves behind keep running in their unit; see
/// [`CappedOutput::lingering`].
///
/// # Errors
/// When it cannot start, is refused its unit, or times out.
pub async fn run_capped(
    command: Command,
    spec: RunSpec<'_>,
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<CappedOutput, ToolError> {
    run_with(command, spec, stdin, timeout, None, None).await
}

pub(crate) async fn run_with(
    command: Command,
    spec: RunSpec<'_>,
    stdin: Option<&[u8]>,
    timeout: Duration,
    container: Option<ContainerGuard>,
    foreground: Option<&crate::processes::Foreground>,
) -> Result<CappedOutput, ToolError> {
    // Registered before the command starts, so a halt sent meanwhile is not missed.
    let mut notified = std::pin::pin!(foreground.map(crate::processes::Foreground::halted));
    if let Some(notified) = notified.as_mut().as_pin_mut() {
        notified.enable();
    }
    if foreground.is_some_and(crate::processes::Foreground::closed) {
        return Err(crate::processes::session_over());
    }
    let mut capped = Capped::spawn(command, spec, stdin.is_some(), container)?;
    let input = capped.stdin.take();
    // The readers run before anything is written: a command that answers while it still reads
    // (`git hash-object --stdin-paths`) would otherwise fill its output pipe and stop reading.
    let out = Reader::start(capped.stdout.take());
    let err = Reader::start(capped.stderr.take());
    let write = async {
        if let (Some(bytes), Some(mut pipe)) = (stdin, input) {
            // A command that exits without reading its input is not an error. The pipe is
            // dropped after the write, so the command sees the end of its input.
            let _ = pipe.write_all(bytes).await;
            drop(pipe);
        }
    };
    // Writing and waiting are both inside the timeout.
    let waiting = async { tokio::join!(write, capped.wait()).1 };
    let halted = async {
        match notified.as_mut().as_pin_mut() {
            Some(notified) => notified.await,
            None => std::future::pending().await,
        }
    };
    let outcome = tokio::select! {
        () = halted => {
            // The run's folder is about to be read back or deleted: nothing may write it.
            capped.kill().await;
            out.task.abort();
            err.task.abort();
            return Err(ToolError::Io("stopped: the run ended".into()));
        }
        outcome = tokio::time::timeout(timeout, waiting) => match outcome {
        Ok(outcome) => outcome,
        Err(_) => {
            // The whole tree, and a container's guard then removes the container.
            capped.kill().await;
            out.task.abort();
            err.task.abort();
            return Err(ToolError::Timeout(timeout.as_secs()));
        }
        },
    };
    let drain = DRAIN.min(timeout);
    let stdout = out.finish(drain).await;
    let stderr = err.finish(DRAIN.min(timeout)).await;
    let (code, limited) = match outcome {
        Outcome::Exited(code) => (code, None),
        Outcome::Limited(text) => (None, Some(text)),
        Outcome::Stopped => (None, None),
    };
    let leftovers = capped.leftovers().await;
    let lingering = if leftovers.is_empty() {
        None
    } else {
        capped.linger()
    };
    Ok(CappedOutput {
        code,
        stdout,
        stderr,
        limited,
        leftovers,
        lingering,
    })
}

/// How a supervised process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// It exited (`None`: ended by a signal).
    Exited(Option<i32>),
    /// A cap stopped it; the text says which and where the setting is. The same text went to the
    /// interface as a `resource.limited` notice.
    Limited(String),
    /// It was stopped by [`Supervised::stop`], or by dropping the handle.
    Stopped,
}

impl From<Outcome> for Ended {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Exited(code) => Ended::Exited(code),
            Outcome::Limited(text) => Ended::Limited(text),
            Outcome::Stopped => Ended::Stopped,
        }
    }
}

/// A long-lived process (an MCP server, the browser) running in its unit, or on its own when the
/// daemon has no caps for its class. Dropping it stops everything it started.
#[derive(Debug)]
pub struct Supervised {
    id: Option<u32>,
    in_unit: bool,
    stop_requested: std::sync::atomic::AtomicBool,
    ended: tokio::sync::watch::Receiver<Option<Ended>>,
    finished: tokio::sync::watch::Receiver<Option<bool>>,
    /// The unit's own answer, which can still turn to yes after `finished` said no.
    tree: Option<TreeExit>,
    stop: tokio::sync::mpsc::UnboundedSender<()>,
    unit: Option<imperium_limits::UnitHandle>,
}

/// A started [`Supervised`] process and its standard streams (those piped by [`SpawnIo`]).
#[derive(Debug)]
pub struct Started {
    pub stdin: Option<ChildStdin>,
    pub stdout: Option<ChildStdout>,
    pub stderr: Option<ChildStderr>,
    pub process: Supervised,
}

impl Supervised {
    /// The main process's id.
    #[must_use]
    pub fn id(&self) -> Option<u32> {
        self.id
    }

    /// Whether it runs in a cap unit (which stops everything it started), or on its own.
    #[must_use]
    pub fn in_unit(&self) -> bool {
        self.in_unit
    }

    /// How it ended, once it has.
    #[must_use]
    pub fn ended(&self) -> Option<Ended> {
        self.ended.borrow().clone()
    }

    /// Waits for it to end.
    pub async fn wait(&mut self) -> Ended {
        match self.ended.wait_for(Option::is_some).await {
            Ok(ended) => ended.clone().unwrap_or(Ended::Stopped),
            // The watcher is gone only with the runtime.
            Err(_) => Ended::Stopped,
        }
    }

    /// Waits up to `within` for it to end.
    pub async fn ended_within(&self, within: Duration) -> Option<Ended> {
        let mut ended = self.ended.clone();
        let reached = tokio::time::timeout(within, ended.wait_for(Option::is_some)).await;
        reached.ok()?.ok()?.clone()
    }

    /// A view of how it ends that stays valid when this handle is gone or replaced: what a call in
    /// flight keeps to learn that a cap stopped the process it was talking to.
    #[must_use]
    pub fn watch(&self) -> EndWatch {
        EndWatch(self.ended.clone())
    }

    /// Suspends the whole tree; `false` when it has no unit or cannot be confirmed suspended
    /// (see [`imperium_limits::UnitHandle::freeze`]).
    #[must_use]
    pub fn freeze(&self) -> bool {
        self.unit
            .as_ref()
            .is_some_and(imperium_limits::UnitHandle::freeze)
    }

    pub fn thaw(&self) {
        if let Some(unit) = &self.unit {
            unit.thaw();
        }
    }

    /// Stops the whole tree. [`Supervised::ended`] then says [`Ended::Stopped`], unless a cap or
    /// the process itself got there first.
    pub fn stop(&self) {
        use std::sync::atomic::Ordering;
        if !self.stop_requested.swap(true, Ordering::SeqCst) {
            let _ = self.stop.send(());
        }
    }

    /// A completion waiter that does not keep the stop handle alive.
    pub fn completion(&self) -> impl std::future::Future<Output = ()> + Send + use<> {
        let mut finished = self.finished.clone();
        async move {
            let _ = finished.wait_for(Option::is_some).await;
        }
    }

    /// Checks the unit's tree rather than just its process leader. When supervision ended
    /// without proof this looks again, which reads the process table: call it off the async
    /// workers.
    #[must_use]
    pub fn tree_exited(&self) -> bool {
        let finished = *self.finished.borrow();
        match finished {
            Some(true) => true,
            Some(false) => self.tree.as_ref().is_some_and(TreeExit::confirmed),
            None => false,
        }
    }
}

/// See [`Supervised::watch`].
#[derive(Debug, Clone)]
pub struct EndWatch(tokio::sync::watch::Receiver<Option<Ended>>);

impl EndWatch {
    /// How the process ended, once it has.
    #[must_use]
    pub fn ended(&self) -> Option<Ended> {
        self.0.borrow().clone()
    }

    /// Waits up to `within` for it to end.
    pub async fn ended_within(&self, within: Duration) -> Option<Ended> {
        let mut ended = self.0.clone();
        let reached = tokio::time::timeout(within, ended.wait_for(Option::is_some)).await;
        reached.ok()?.ok()?.clone()
    }
}

impl Drop for Supervised {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts `command` for `spec`'s class, in a unit when the daemon has caps for it, with the
/// streams `io` sets. A cap that stops it is reported to the interface as it happens, and shows
/// in [`Supervised::ended`] with the text for whoever was waiting on it.
///
/// Needs a Tokio runtime.
///
/// # Errors
/// When it cannot start, or its unit could not be made (`refused_start`, reported; nothing of it
/// ran).
pub fn start_supervised(
    command: Command,
    spec: RunSpec<'_>,
    io: SpawnIo,
) -> Result<Started, ToolError> {
    let mut capped = Capped::spawn_io(command, spec, io, None)?;
    let stdin = capped.stdin.take();
    let stdout = capped.stdout.take();
    let stderr = capped.stderr.take();
    let id = capped.id();
    let unit = capped.handle();
    let in_unit = unit.is_some();
    let tree = capped.tree_exit();
    let (ended_tx, ended_rx) = tokio::sync::watch::channel(None);
    let (finished_tx, finished) = tokio::sync::watch::channel(None);
    let (stop_tx, mut stop_rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    tokio::spawn(async move {
        let (ended, stopping) = tokio::select! {
            outcome = capped.wait() => (Ended::from(outcome), false),
            // A stop, or the handle dropped.
            _ = stop_rx.recv() => {
                capped.kill().await;
                let ended = match capped.wait().await {
                    Outcome::Limited(text) => Ended::Limited(text),
                    _ => Ended::Stopped,
                };
                (ended, true)
            }
        };
        let _ = ended_tx.send(Some(ended));
        // What the process left behind stays capped until it is gone, or until a stop.
        let exited = if stopping {
            capped.wait_tree().await
        } else {
            tokio::select! {
                exited = capped.wait_tree() => exited,
                _ = stop_rx.recv() => {
                    capped.kill().await;
                    capped.wait_tree().await
                }
            }
        };
        let _ = finished_tx.send(Some(exited));
    });
    Ok(Started {
        stdin,
        stdout,
        stderr,
        process: Supervised {
            id,
            in_unit,
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            ended: ended_rx,
            finished,
            tree,
            stop: stop_tx,
            unit,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_completed_supervision_wait_does_not_prove_tree_exit() {
        let (_, ended) = tokio::sync::watch::channel(Some(Ended::Stopped));
        let (confirmed, finished) = tokio::sync::watch::channel(None);
        let (stop, _) = tokio::sync::mpsc::unbounded_channel();
        let process = Supervised {
            id: None,
            in_unit: true,
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            ended,
            finished,
            tree: None,
            stop,
            unit: None,
        };
        confirmed.send(Some(false)).unwrap();
        tokio::time::timeout(Duration::from_secs(1), process.completion())
            .await
            .unwrap();
        assert!(!process.tree_exited());
    }
}
