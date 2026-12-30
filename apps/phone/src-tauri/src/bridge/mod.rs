//! The command layer between the page and the paired computers, with no Tauri type in it: the
//! commands in `lib.rs` only pass their arguments here, and the tests drive it over an in-memory
//! transport. It owns one link per paired computer (`link.rs`), the list of computers and the
//! device tokens. The page never gets a token: `scrub.rs` guards what computers send, and
//! `sentinel.rs` checks everything that leaves this module.

mod error;
mod link;
mod scrub;
#[cfg(test)]
mod sentinel;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use imperium_phone_link::{Credential, CredentialError, LinkError, Paired, Token, Transport};
use serde::Serialize;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::computers::{Computer, ComputerStore};
use crate::lock::AppLock;
use crate::pairing::{PairRequest, PairingEntry};

pub use error::{BridgeError, ErrorKind};
use link::{Command, LinkTask};
use scrub::clean_cut_error;

/// How many calls may wait for one computer before more are refused.
const QUEUED_CALLS: usize = 64;

/// Reaches computers. The app uses `PinnedDialer`; tests hand out in-memory transports.
pub trait Dialer: Send + Sync {
    /// The way to a paired computer, which trusts only the key it was paired with.
    fn transport(&self, computer: &Computer) -> Result<Arc<dyn Transport>, LinkError>;
    /// Exchanges the one-time code for a device token, naming this phone `device`.
    fn pair<'a>(
        &'a self,
        request: &'a PairRequest,
        device: &'a str,
    ) -> BoxFuture<'a, Result<Paired, LinkError>>;
    /// Records what the last pairing learned about `computer`, once it has its id.
    fn adopted(&self, _computer: &mut Computer) {}
    /// Deletes what the dialer keeps for a computer that is being forgotten.
    fn forget(&self, _id: &str) {}
}

/// Where a computer's link stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkStatus {
    Connecting,
    Connected,
    /// Not reachable now; the link tries again by itself.
    Offline,
    /// The computer refused this phone, or there is no token: only pairing again helps.
    Unpaired,
    /// The computer's key is not the paired one: only pairing again helps.
    CertificateChanged,
    /// Trying again does not help (an incompatible version, for example).
    Stopped,
}

/// A paired computer as the page sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ComputerView {
    pub id: String,
    pub name: String,
    pub address: String,
    pub status: LinkStatus,
    /// Why it is not connected, in words for the user.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// What the computer granted this phone, from the last handshake.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
}

/// What the page is told without asking.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BridgeEvent {
    /// A computer's link changed.
    Status { computer: ComputerView },
    /// A computer sent a notification.
    Notification {
        computer: String,
        method: String,
        params: Value,
    },
}

/// Receives the events. It is called with the bridge locked, so it must not call back into it.
pub type EventSink = Box<dyn Fn(BridgeEvent) + Send + Sync>;

/// One computer's running or stopped link.
struct Link {
    /// Tells this link from an earlier one to the same computer, whose last steps must not count.
    generation: u64,
    status: LinkStatus,
    message: Option<String>,
    scopes: Option<Vec<String>>,
    commands: mpsc::Sender<Command>,
    task: JoinHandle<()>,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Registry {
    computers: ComputerStore,
    links: HashMap<String, Link>,
    generations: u64,
    sink: Option<EventSink>,
}

impl Registry {
    fn view(&self, computer: &Computer) -> ComputerView {
        let link = self.links.get(&computer.id);
        ComputerView {
            id: computer.id.clone(),
            name: computer.name.clone(),
            address: if computer.url.is_empty() {
                "through Imperium Cloud".into()
            } else {
                computer.url.clone()
            },
            status: link.map_or(LinkStatus::Offline, |link| link.status),
            message: link.and_then(|link| link.message.clone()),
            scopes: link.and_then(|link| link.scopes.clone()),
        }
    }

    fn emit(&self, event: BridgeEvent) {
        if let Some(sink) = &self.sink {
            sink(event);
        }
    }

    fn emit_status(&self, id: &str) {
        if let Some(computer) = self.computers.get(id) {
            self.emit(BridgeEvent::Status {
                computer: self.view(computer),
            });
        }
    }

    /// The link to `id`, if it is still the one of `generation`.
    fn current(&mut self, id: &str, generation: u64) -> Option<&mut Link> {
        self.links
            .get_mut(id)
            .filter(|link| link.generation == generation)
    }
}

/// What the bridge and its links share.
struct Shared {
    dialer: Arc<dyn Dialer>,
    credentials: Arc<dyn Credential>,
    /// Never held across an await. The credential store is only written with it held, so a link
    /// that was replaced cannot delete the token of the one that replaced it.
    registry: Mutex<Registry>,
}

impl Shared {
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records where the link of `generation` stands and tells the page.
    fn set_status(&self, id: &str, generation: u64, status: LinkStatus, message: Option<String>) {
        let mut registry = self.registry();
        let Some(link) = registry.current(id, generation) else {
            return;
        };
        link.status = status;
        link.message = message;
        registry.emit_status(id);
    }

    /// Records the scopes of the handshake; the status that follows tells the page.
    fn set_scopes(&self, id: &str, generation: u64, scopes: Option<Vec<String>>) {
        if let Some(link) = self.registry().current(id, generation) {
            link.scopes = scopes;
        }
    }

    /// Passes a notification on, unless the link it came over was replaced.
    fn notify(&self, id: &str, generation: u64, method: String, params: Value) {
        let mut registry = self.registry();
        if registry.current(id, generation).is_some() {
            registry.emit(BridgeEvent::Notification {
                computer: id.to_string(),
                method,
                params,
            });
        }
    }

    /// The computer refused the token (this phone was revoked): deletes it and says so.
    fn refused(&self, id: &str, generation: u64) {
        let mut registry = self.registry();
        if registry.current(id, generation).is_none() {
            return;
        }
        let deleted = self.credentials.delete(id);
        if let Some(link) = registry.current(id, generation) {
            link.status = LinkStatus::Unpaired;
            link.message = Some(match deleted {
                Ok(()) => "this computer no longer accepts this phone: pair again".into(),
                Err(error) => format!(
                    "this computer no longer accepts this phone, and its old key could not be \
                     deleted ({error}): pair again"
                ),
            });
        }
        registry.emit_status(id);
    }
}

pub struct Bridge {
    shared: Arc<Shared>,
    lock: Arc<AppLock>,
}

impl Bridge {
    pub fn new(
        dialer: Arc<dyn Dialer>,
        credentials: Arc<dyn Credential>,
        computers: ComputerStore,
        lock: Arc<AppLock>,
    ) -> Self {
        Bridge {
            lock,
            shared: Arc::new(Shared {
                dialer,
                credentials,
                registry: Mutex::new(Registry {
                    computers,
                    links: HashMap::new(),
                    generations: 0,
                    sink: None,
                }),
            }),
        }
    }

    /// Starts a link to `computer`, replacing any it has. Must run on the async runtime.
    fn start(&self, registry: &mut Registry, computer: Computer) {
        registry.generations += 1;
        let generation = registry.generations;
        let (commands, receiver) = mpsc::channel(QUEUED_CALLS);
        let id = computer.id.clone();
        let task = LinkTask {
            shared: Arc::clone(&self.shared),
            computer,
            generation,
            commands: receiver,
        };
        let link = Link {
            generation,
            status: LinkStatus::Connecting,
            message: None,
            scopes: None,
            commands,
            task: tokio::spawn(task.run()),
        };
        registry.links.insert(id.clone(), link);
        registry.emit_status(&id);
    }

    /// The paired computers, in the order they were paired.
    pub fn computers(&self) -> Vec<ComputerView> {
        let registry = self.shared.registry();
        registry
            .computers
            .all()
            .iter()
            .map(|computer| registry.view(computer))
            .collect()
    }

    /// Sends events to `sink` from now on (instead of any earlier one), tells it where every
    /// link stands and starts the links that never ran.
    pub fn subscribe(&self, sink: EventSink) {
        let mut registry = self.shared.registry();
        registry.sink = Some(sink);
        let computers = registry.computers.all().to_vec();
        for computer in computers {
            if registry.links.contains_key(&computer.id) {
                registry.emit_status(&computer.id);
            } else {
                self.start(&mut registry, computer);
            }
        }
    }

    /// Pairs with a computer and starts its link. Pairing again with a computer already in the
    /// list, by its key or its address, replaces its token, its address and its key.
    pub async fn pair(
        &self,
        entry: PairingEntry,
        device: &str,
        now: u64,
    ) -> Result<ComputerView, BridgeError> {
        let request = entry.check(now)?;
        match self.shared.dialer.pair(&request, device).await {
            Ok(paired) => self.adopt(&request, paired.token),
            Err(error) => Err(self.pairing_failed(&request, error.into())),
        }
    }

    /// `error` as the page may see it. The computer may already be paired, and so know a token
    /// that it could repeat in its refusal.
    fn pairing_failed(&self, request: &PairRequest, error: BridgeError) -> BridgeError {
        let id = record_for(&self.shared.registry().computers, request).id;
        match self.shared.credentials.load(&id) {
            Ok(Some(token)) => clean_cut_error(error, &token),
            Ok(None) => error,
            // What the computer wrote cannot be checked for a token that cannot be read.
            Err(_) => BridgeError::new(error.kind, "the pairing failed"),
        }
    }

    fn adopt(&self, request: &PairRequest, token: Token) -> Result<ComputerView, BridgeError> {
        let mut registry = self.shared.registry();
        let mut computer = record_for(&registry.computers, request);
        self.shared.dialer.adopted(&mut computer);
        self.shared
            .credentials
            .store(&computer.id, token)
            .map_err(storage_failed)?;
        if let Err(error) = registry.computers.save(computer.clone()) {
            // Without its record the token is of no use; the save's error is the one to report.
            let _ = self.shared.credentials.delete(&computer.id);
            return Err(BridgeError::new(ErrorKind::Storage, error));
        }
        self.start(&mut registry, computer.clone());
        Ok(registry.view(&computer))
    }

    /// Ends the link, deletes the token and forgets the computer. The computer still lists this
    /// phone until the user revokes it there: a phone may not do that itself.
    pub fn unpair(&self, id: &str) -> Result<(), BridgeError> {
        let mut registry = self.shared.registry();
        let Some(computer) = registry.computers.get(id).cloned() else {
            return Ok(());
        };
        registry.links.remove(id);
        self.shared.dialer.forget(id);
        if let Err(error) = self.shared.credentials.delete(id) {
            self.start(&mut registry, computer);
            return Err(storage_failed(error));
        }
        registry
            .computers
            .remove(id)
            .map_err(|error| BridgeError::new(ErrorKind::Storage, error))
    }

    /// Replaces every running link, so that each takes its way to its computer afresh from the
    /// credential store. Links that never ran stay so.
    pub fn restart_all(&self) {
        let mut registry = self.shared.registry();
        let computers = registry.computers.all().to_vec();
        for computer in computers {
            if registry.links.contains_key(&computer.id) {
                self.start(&mut registry, computer);
            }
        }
    }

    /// Tries a computer again now: at once when the link waits, with a check when it seems
    /// connected (the phone may have slept), and from the start when it had stopped. A changed
    /// key is refused again: the pin stays the paired one.
    pub fn reconnect(&self, id: &str) -> Result<(), BridgeError> {
        let mut registry = self.shared.registry();
        let computer = registry
            .computers
            .get(id)
            .cloned()
            .ok_or_else(BridgeError::unknown_computer)?;
        let running = registry
            .links
            .get(id)
            .filter(|link| !link.commands.is_closed());
        match running {
            // A full queue means the link is awake.
            Some(link) => drop(link.commands.try_send(Command::Wake)),
            None => self.start(&mut registry, computer),
        }
        Ok(())
    }

    /// The switch of the app lock.
    pub fn lock(&self) -> &AppLock {
        &self.lock
    }

    /// Calls `method` on a computer and returns its result. A call that acts on the computer
    /// first waits for the app lock.
    pub async fn call(
        &self,
        id: &str,
        method: String,
        params: Value,
    ) -> Result<Value, BridgeError> {
        // Before the call is queued: its time limit must not run while the prompt is open.
        if !self.shared.registry().links.contains_key(id) {
            return Err(BridgeError::unknown_computer());
        }
        self.lock.check(&method).await?;
        if method == "session.agent_ask" {
            return link::ask(&self.shared, id, params).await;
        }
        let (reply, answer) = oneshot::channel();
        {
            let registry = self.shared.registry();
            let link = registry
                .links
                .get(id)
                .ok_or_else(BridgeError::unknown_computer)?;
            link.commands
                .try_send(Command::Call {
                    method,
                    params,
                    reply,
                })
                .map_err(|_| not_running(link))?;
        }
        answer.await.unwrap_or_else(|_| {
            let registry = self.shared.registry();
            Err(registry
                .links
                .get(id)
                .map_or_else(BridgeError::unknown_computer, not_running))
        })
    }
}

/// The record a pairing by `request` belongs to: a known computer's, or a new one.
fn record_for(computers: &ComputerStore, request: &PairRequest) -> Computer {
    let hex = |bytes: &[u8]| -> String { bytes.iter().map(|byte| format!("{byte:02x}")).collect() };
    let key = hex(&request.noise.daemon_key);
    let Some((address, pin)) = &request.lan else {
        // Named by the fingerprint the computer shows as its own.
        let addr = request.relay.as_ref().map(|relay| hex(&relay.addr));
        return computers.record_for_relay(&addr.unwrap_or_default(), &key);
    };
    let mut computer = computers.record_for(address.host(), &address.url(), &pin.to_hex());
    // One paired through the relay alone, now with an address, keeps its record.
    if let Some(known) = computers
        .all()
        .iter()
        .find(|known| known.url.is_empty() && known.daemon_key.as_ref() == Some(&key))
    {
        computer.id = known.id.clone();
    }
    computer.daemon_key = Some(key);
    computer
}

fn storage_failed(error: CredentialError) -> BridgeError {
    LinkError::Credential(error.0).into()
}

/// Why a call to a link that takes none fails.
fn not_running(link: &Link) -> BridgeError {
    let kind = match link.status {
        LinkStatus::Unpaired => ErrorKind::Unpaired,
        LinkStatus::CertificateChanged => ErrorKind::CertificateChanged,
        LinkStatus::Stopped => ErrorKind::Failed,
        LinkStatus::Connecting | LinkStatus::Connected | LinkStatus::Offline => {
            return BridgeError::offline();
        }
    };
    BridgeError::new(kind, link.message.clone().unwrap_or_default())
}
