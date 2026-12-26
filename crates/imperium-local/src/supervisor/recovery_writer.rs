//! Orders journal changes on the blocking pool without holding the admission mutex.

use std::io;
use std::sync::Weak;

use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use super::recovery::RecoveryPause;
use super::{RecoveryStore, Server, Supervisor};

type ClearResult = oneshot::Receiver<io::Result<()>>;

/// Where pauses are kept. Without a usable journal they stay in memory for this run.
#[derive(Default)]
pub(super) enum RecoveryStorage {
    #[default]
    Volatile,
    Ready(RecoveryWriter),
    /// The journal could not be trusted or read when the daemon started.
    Refused,
}

impl RecoveryStorage {
    pub(super) fn refused(&self) -> bool {
        matches!(self, Self::Refused)
    }

    pub(super) fn closing(&self) -> bool {
        matches!(self, Self::Ready(writer) if writer.send.is_none())
    }

    pub(super) fn pause(&self, model: &str, reason: RecoveryPause) -> io::Result<bool> {
        match self {
            Self::Volatile | Self::Refused => Ok(false),
            Self::Ready(writer) => {
                writer.queue(Write::Pause {
                    model: model.to_owned(),
                    reason,
                })?;
                Ok(true)
            }
        }
    }

    pub(super) fn clear(
        &self,
        model: &str,
        server: Weak<dyn Server>,
    ) -> io::Result<Option<ClearResult>> {
        match self {
            Self::Volatile | Self::Refused => Ok(None),
            Self::Ready(writer) => {
                let (reply, done) = oneshot::channel();
                writer.queue(Write::Clear {
                    model: model.to_owned(),
                    server,
                    reply,
                })?;
                Ok(Some(done))
            }
        }
    }

    pub(super) fn finish(&mut self) -> Option<JoinHandle<()>> {
        let Self::Ready(writer) = self else {
            return None;
        };
        // This takes the only sender under the admission lock. All writes already accepted
        // precede channel closure; the worker drains them before its join completes.
        writer.send.take();
        writer.task.take()
    }

    #[cfg(test)]
    pub(super) fn barrier(&self) -> Option<oneshot::Receiver<()>> {
        let Self::Ready(writer) = self else {
            return None;
        };
        let (reply, done) = oneshot::channel();
        writer.queue(Write::Barrier(reply)).ok()?;
        Some(done)
    }
}

pub(super) struct RecoveryWriter {
    send: Option<mpsc::UnboundedSender<Write>>,
    task: Option<JoinHandle<()>>,
}

impl RecoveryWriter {
    pub(super) fn new(store: RecoveryStore, supervisor: Weak<Supervisor>) -> Self {
        let (send, receive) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(store, receive, supervisor));
        Self {
            send: Some(send),
            task: Some(task),
        }
    }

    fn queue(&self, write: Write) -> io::Result<()> {
        self.send
            .as_ref()
            .ok_or_else(unavailable)?
            .send(write)
            .map_err(|_| unavailable())
    }
}

enum Write {
    Pause {
        model: String,
        reason: RecoveryPause,
    },
    Clear {
        model: String,
        server: Weak<dyn Server>,
        reply: oneshot::Sender<io::Result<()>>,
    },
    #[cfg(test)]
    Barrier(oneshot::Sender<()>),
}

impl Write {
    fn apply(&self, store: &mut RecoveryStore) -> io::Result<()> {
        match self {
            Self::Pause { model, reason } => store.pause(model.clone(), *reason),
            Self::Clear {
                model,
                server,
                reply,
            } => store.clear(model, || {
                reply.is_closed()
                    || server
                        .upgrade()
                        .is_none_or(|server| server.exited().is_some())
            }),
            #[cfg(test)]
            Self::Barrier(_) => Ok(()),
        }
    }

    fn complete(self, supervisor: &Weak<Supervisor>, saved: io::Result<()>) {
        match self {
            Self::Pause { model, reason } => {
                if let Some(supervisor) = supervisor.upgrade() {
                    supervisor.pause_write_finished(&model, reason, saved);
                }
            }
            Self::Clear { reply, .. } => {
                let _ = reply.send(saved);
            }
            #[cfg(test)]
            Self::Barrier(reply) => {
                let _ = reply.send(());
            }
        }
    }
}

async fn run(
    mut store: RecoveryStore,
    mut receive: mpsc::UnboundedReceiver<Write>,
    supervisor: Weak<Supervisor>,
) {
    while let Some(write) = receive.recv().await {
        let done = tokio::task::spawn_blocking(move || {
            let saved = write.apply(&mut store);
            (store, write, saved)
        })
        .await;
        match done {
            Ok((recovered, write, saved)) => {
                store = recovered;
                write.complete(&supervisor, saved);
            }
            Err(error) => {
                tracing::error!(%error, "GPU recovery journal worker stopped");
                return;
            }
        }
    }
}

fn unavailable() -> io::Error {
    io::Error::other("the GPU recovery store is unavailable")
}
