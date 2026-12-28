//! One computer's link: it connects with the stored token, serves calls and passes notifications
//! on while connected, and connects again after a loss. It stops for good on what trying again
//! cannot fix; above all it never connects to a computer whose key is not the paired one.

use std::sync::Arc;
use std::time::Duration;

use imperium_phone_link::{Backoff, Connection, LinkError, Token, Transport, random_unit};
use imperium_protocol::methods::Peer;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep, timeout};

use super::error::BridgeError;
use super::scrub::{clean_error, clean_text, clean_value};
use super::{LinkStatus, Shared};
use crate::computers::Computer;

/// The longest a connection may take, its handshake included.
const CONNECT_LIMIT: Duration = Duration::from_secs(20);
/// The longest a call may take. A link that does not answer in time is given up.
const CALL_LIMIT: Duration = Duration::from_secs(30);
/// How long a link may be silent before it is checked.
const QUIET_LIMIT: Duration = Duration::from_secs(30);
/// How long the check may take.
const CHECK_LIMIT: Duration = Duration::from_secs(10);
/// A connection that lasted this long starts the waits between attempts from the shortest again.
const STEADY_AFTER: Duration = Duration::from_secs(10);

pub(super) type Reply = oneshot::Sender<Result<Value, BridgeError>>;

pub(super) enum Command {
    Call {
        method: String,
        params: Value,
        reply: Reply,
    },
    /// Try now, or check the connection now.
    Wake,
}

pub(super) struct LinkTask {
    pub(super) shared: Arc<Shared>,
    pub(super) computer: Computer,
    pub(super) generation: u64,
    pub(super) commands: mpsc::Receiver<Command>,
}

/// Why a link ended for good, and what the page is told about it.
struct End {
    error: LinkError,
    message: String,
}

impl From<LinkError> for End {
    fn from(error: LinkError) -> Self {
        End {
            message: error.to_string(),
            error,
        }
    }
}

fn client() -> Peer {
    Peer {
        name: "imperium-phone".into(),
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

/// Answers a command that arrived while there is no connection.
fn refuse(command: Command) {
    if let Command::Call { reply, .. } = command {
        // The caller may have gone.
        let _ = reply.send(Err(BridgeError::offline()));
    }
}

impl LinkTask {
    pub(super) async fn run(mut self) {
        // `None`: the bridge dropped the link, and there is nobody left to tell.
        if let Some(end) = self.keep_connected().await {
            self.stopped(end);
        }
    }

    fn status(&self, status: LinkStatus, message: Option<String>) {
        self.shared
            .set_status(&self.computer.id, self.generation, status, message);
    }

    /// Says why the link ended for good.
    fn stopped(&self, end: End) {
        let status = match end.error {
            LinkError::Unauthorized => {
                self.shared.refused(&self.computer.id, self.generation);
                return;
            }
            LinkError::NotPaired => LinkStatus::Unpaired,
            LinkError::PinMismatch => LinkStatus::CertificateChanged,
            _ => LinkStatus::Stopped,
        };
        self.status(status, Some(end.message));
    }

    /// Connects, serves and connects again until an error that trying again cannot fix.
    async fn keep_connected(&mut self) -> Option<End> {
        let transport = match self.shared.dialer.transport(&self.computer) {
            Ok(transport) => transport,
            Err(error) => return Some(error.into()),
        };
        let token = match self.shared.credentials.load(&self.computer.id) {
            Ok(Some(token)) => token,
            Ok(None) => return Some(LinkError::NotPaired.into()),
            Err(error) => return Some(LinkError::Credential(error.0).into()),
        };
        let backoff = Backoff::default();
        let mut failures = 0u32;
        loop {
            self.status(LinkStatus::Connecting, None);
            let lost = match self.connect(&*transport, &token).await? {
                Ok(connection) => {
                    self.shared.set_scopes(
                        &self.computer.id,
                        self.generation,
                        connection.scopes().map(<[String]>::to_vec),
                    );
                    self.status(LinkStatus::Connected, None);
                    let since = Instant::now();
                    let lost = self.serve(connection, &token).await?;
                    if since.elapsed() >= STEADY_AFTER {
                        failures = 0;
                    }
                    lost
                }
                Err(error) if error.is_retryable() => error,
                Err(error) => {
                    let message = clean_text(error.to_string(), &token);
                    return Some(End { error, message });
                }
            };
            self.status(
                LinkStatus::Offline,
                Some(clean_text(lost.to_string(), &token)),
            );
            self.wait(backoff.delay(failures, random_unit())).await?;
            failures = failures.saturating_add(1);
        }
    }

    /// Opens a connection, refusing the calls that arrive meanwhile. `None` once the link is
    /// dropped.
    async fn connect(
        &mut self,
        transport: &dyn Transport,
        token: &Token,
    ) -> Option<Result<Connection, LinkError>> {
        let opening = timeout(CONNECT_LIMIT, Connection::open(transport, token, client()));
        tokio::pin!(opening);
        loop {
            tokio::select! {
                opened = &mut opening => {
                    return Some(opened.unwrap_or(Err(LinkError::Timeout)));
                }
                command = self.commands.recv() => refuse(command?),
            }
        }
    }

    /// Waits before the next attempt, or until the user asks for one. `None` once the link is
    /// dropped.
    async fn wait(&mut self, delay: Duration) -> Option<()> {
        let waiting = sleep(delay);
        tokio::pin!(waiting);
        loop {
            tokio::select! {
                () = &mut waiting => return Some(()),
                command = self.commands.recv() => match command? {
                    Command::Wake => return Some(()),
                    call => refuse(call),
                },
            }
        }
    }

    /// Serves calls and passes notifications on until the connection is lost, and returns why.
    /// `None` once the link is dropped.
    async fn serve(&mut self, mut connection: Connection, token: &Token) -> Option<LinkError> {
        loop {
            // A message is only taken off the connection whole, so dropping the wait for one when
            // another branch is ready loses nothing.
            let lost = tokio::select! {
                command = self.commands.recv() => match command? {
                    Command::Call { method, params, reply } => {
                        call(&mut connection, &method, params, reply, token).await
                    }
                    Command::Wake => check(&mut connection).await,
                },
                notification = connection.next_notification() => match notification {
                    Ok(notification) => {
                        self.shared.notify(
                            &self.computer.id,
                            self.generation,
                            clean_text(notification.method, token),
                            clean_value(notification.params, token),
                        );
                        Ok(())
                    }
                    Err(error) => Err(error),
                },
                () = sleep(QUIET_LIMIT) => check(&mut connection).await,
            };
            if let Err(error) = lost {
                return Some(error);
            }
        }
    }
}

/// How long `session.agent_ask` waits: just above the `timeout_s` the app asks for.
const ASK_LIMIT: Duration = Duration::from_secs(130);

/// `session.agent_ask` waits for a model, far longer than the link's calls, which run one at a
/// time: it has a short connection of its own, so approvals and notifications are not held up.
pub(super) async fn ask(shared: &Shared, id: &str, params: Value) -> Result<Value, BridgeError> {
    let computer = shared
        .registry()
        .computers
        .all()
        .iter()
        .find(|computer| computer.id == id)
        .cloned()
        .ok_or_else(BridgeError::unknown_computer)?;
    let transport = shared.dialer.transport(&computer)?;
    let token = shared
        .credentials
        .load(id)
        .map_err(|error| LinkError::Credential(error.0))?
        .ok_or(LinkError::NotPaired)?;
    let mut connection = timeout(
        CONNECT_LIMIT,
        Connection::open(&*transport, &token, client()),
    )
    .await
    .unwrap_or(Err(LinkError::Timeout))?;
    let answer = timeout(
        ASK_LIMIT,
        connection.call_value("session.agent_ask", params),
    )
    .await
    .unwrap_or(Err(LinkError::Timeout));
    match answer {
        Ok(value) => Ok(clean_value(value, &token)),
        Err(error @ LinkError::Rpc(_)) => Err(clean_error(BridgeError::from(error), &token)),
        Err(_) => Err(BridgeError::offline()),
    }
}

/// Makes one call and answers it. An error means the connection cannot be used any more.
async fn call(
    connection: &mut Connection,
    method: &str,
    params: Value,
    reply: Reply,
    token: &Token,
) -> Result<(), LinkError> {
    let answer = timeout(CALL_LIMIT, connection.call_value(method, params))
        .await
        .unwrap_or(Err(LinkError::Timeout));
    let (answer, lost) = match answer {
        Ok(value) => (Ok(clean_value(value, token)), Ok(())),
        Err(error @ LinkError::Rpc(_)) => (Err(BridgeError::from(error)), Ok(())),
        Err(error) => (Err(BridgeError::offline()), Err(error)),
    };
    // The caller may have gone.
    let _ = reply.send(answer.map_err(|error| clean_error(error, token)));
    lost
}

/// Checks that the computer still answers. An error answer is an answer.
async fn check(connection: &mut Connection) -> Result<(), LinkError> {
    match timeout(CHECK_LIMIT, connection.call_value("system.ping", json!({}))).await {
        Ok(Ok(_) | Err(LinkError::Rpc(_))) => Ok(()),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(LinkError::Timeout),
    }
}
