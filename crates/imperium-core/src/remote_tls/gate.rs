//! A TCP listener whose connections pass [`Admission`] first. The remote TLS listener and the
//! machine pool's (`crate::pool`) both stand behind one: each says how it serves an admitted
//! connection and tells its [`Slot`] whether that connection proved who it is.

use std::collections::HashMap;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;

use super::admission::{Action, Admission, AdmissionParams, Id};

/// Where a connection is in admission, as its task sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Queued,
    Admitted,
    Reply,
    Closed,
}

/// Admission and the connections' phases, shared by the accept loop, the ticker and the
/// connections.
struct Shared {
    admission: Mutex<Admission>,
    started: tokio::time::Instant,
    phases: Mutex<HashMap<Id, watch::Sender<Phase>>>,
    /// Wakes the ticker to look at the next deadline again.
    wake: Notify,
}

impl Shared {
    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    fn admission(&self) -> std::sync::MutexGuard<'_, Admission> {
        self.admission
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Carries out `actions` (outside the admission lock).
    fn apply(&self, actions: Vec<Action>) {
        if actions.is_empty() {
            return;
        }
        let mut phases = self.phases.lock().unwrap_or_else(PoisonError::into_inner);
        for action in actions {
            let (id, phase) = match action {
                Action::Admit(id) => (id, Phase::Admitted),
                Action::Reply(id) => (id, Phase::Reply),
                Action::Close(id) => (id, Phase::Closed),
            };
            if let Some(sender) = phases.get(&id) {
                sender.send_replace(phase);
            }
            if phase == Phase::Closed {
                phases.remove(&id);
            }
        }
    }

    /// [`Shared::apply`], then has the ticker look at the deadlines again.
    fn apply_and_wake(&self, actions: Vec<Action>) {
        self.apply(actions);
        self.wake.notify_one();
    }
}

/// Holds a connection's place in admission until every holder is gone: the connection's task
/// and, after an upgrade, the WebSocket's.
pub(crate) struct Slot {
    shared: Arc<Shared>,
    id: Id,
}

impl Slot {
    /// The connection proved who it is, so it moves to an authenticated slot. `false` when it was
    /// evicted or timed out meanwhile and is being closed.
    pub(crate) fn authenticated(&self) -> bool {
        self.shared.admission().authenticated(self.id)
    }

    /// The connection, from `addr`, failed to. How long its refusal waits for [`Phase::Reply`]
    /// (zero: not at all).
    pub(super) fn failed(&self, addr: IpAddr) -> Duration {
        let now = self.shared.now();
        let (delay, actions) = self.shared.admission().failed(now, self.id, addr);
        self.shared.apply_and_wake(actions);
        delay
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.shared
            .phases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.id);
        let actions = self.shared.admission().closed(self.shared.now(), self.id);
        self.shared.apply_and_wake(actions);
    }
}

/// A connection admission let in.
pub(crate) struct Arrival {
    pub(crate) stream: TcpStream,
    pub(crate) from: SocketAddr,
    pub(crate) slot: Arc<Slot>,
    pub(crate) phase: watch::Receiver<Phase>,
}

/// The running accept loop. Dropping it stops accepting and closes every connection that is not
/// authenticated yet; those that are run on.
pub(crate) struct Gate {
    shared: Arc<Shared>,
    tasks: [JoinHandle<()>; 2],
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gate").finish_non_exhaustive()
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
        // The ticker's time limits end with it. An abort takes hold at an `await`, so a connection
        // the accept loop has just taken still reaches `arrive`, which closes it from here on.
        let actions = self.shared.admission().shut();
        self.shared.apply(actions);
    }
}

impl Gate {
    /// Accepts connections on `listener` within `params` and hands each admitted one to `serve`,
    /// whose future is dropped when admission closes the connection.
    pub(crate) fn open<F, S>(listener: TcpListener, params: AdmissionParams, serve: F) -> Self
    where
        F: Fn(Arrival) -> S + Send + Sync + 'static,
        S: Future<Output = ()> + Send + 'static,
    {
        let mut seed = [0u8; 8];
        // A predictable seed would only let an attacker guess whom eviction picks.
        if getrandom::fill(&mut seed).is_err() {
            seed = u64::from(std::process::id())
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .to_le_bytes();
        }
        let shared = Arc::new(Shared {
            admission: Mutex::new(Admission::new(params, u64::from_le_bytes(seed))),
            started: tokio::time::Instant::now(),
            phases: Mutex::new(HashMap::new()),
            wake: Notify::new(),
        });
        Gate {
            tasks: [
                tokio::spawn(run_ticker(Arc::clone(&shared))),
                tokio::spawn(accept_loop(listener, Arc::clone(&shared), Arc::new(serve))),
            ],
            shared,
        }
    }
}

async fn run_ticker(shared: Arc<Shared>) {
    loop {
        let deadline = shared.admission().next_deadline();
        let sleep = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(shared.started + at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = sleep => {}
            () = shared.wake.notified() => {}
        }
        let actions = shared.admission().tick(shared.now());
        shared.apply(actions);
    }
}

async fn accept_loop<F, S>(listener: TcpListener, shared: Arc<Shared>, serve: Arc<F>)
where
    F: Fn(Arrival) -> S + Send + Sync + 'static,
    S: Future<Output = ()> + Send + 'static,
{
    let mut next_id: Id = 0;
    loop {
        let (stream, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of descriptors and the like: back off rather than spin.
                tracing::debug!(%error, "accepting a remote TLS connection failed");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        next_id += 1;
        let id = next_id;
        let (sender, phase) = watch::channel(Phase::Queued);
        shared
            .phases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, sender);
        let slot = Arc::new(Slot {
            shared: Arc::clone(&shared),
            id,
        });
        let arrival = Arrival {
            stream,
            from,
            slot,
            phase,
        };
        tokio::spawn(connection(arrival, Arc::clone(&serve)));
        let addr = from.ip().to_canonical();
        let actions = shared.admission().arrive(shared.now(), id, addr);
        shared.apply_and_wake(actions);
    }
}

/// Waits until the phase is `wanted` or [`Phase::Closed`]; `true` for `wanted`.
pub(super) async fn reach(phase: &mut watch::Receiver<Phase>, wanted: Phase) -> bool {
    match phase
        .wait_for(|now| *now == wanted || *now == Phase::Closed)
        .await
    {
        Ok(now) => *now == wanted,
        Err(_) => false,
    }
}

async fn connection<F, S>(mut arrival: Arrival, serve: Arc<F>)
where
    F: Fn(Arrival) -> S + Send + Sync + 'static,
    S: Future<Output = ()> + Send + 'static,
{
    if !reach(&mut arrival.phase, Phase::Admitted).await {
        return;
    }
    let mut closed = arrival.phase.clone();
    let served = serve(arrival);
    tokio::select! {
        () = served => {}
        _ = closed.wait_for(|now| *now == Phase::Closed) => {}
    }
}
