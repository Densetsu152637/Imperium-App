use std::collections::VecDeque;

use imperium_protocol::jsonrpc::{
    JsonRpcVersion, Notification, Outcome, Request, RequestId, Response, codes,
};
use imperium_protocol::methods::{HandshakeParams, HandshakeResult, Peer};
use imperium_protocol::{PROTOCOL_VERSION, ProtocolVersion};
use serde_json::Value;

use crate::credential::Token;
use crate::error::LinkError;
use crate::transport::{Duplex, Transport};

/// An open, handshaken link to one computer.
pub struct Connection {
    duplex: Box<dyn Duplex>,
    next_id: i64,
    daemon: HandshakeResult,
    /// The scopes the computer granted this phone. A daemon sends them to a limited
    /// connection only, beside the fields of [`HandshakeResult`].
    scopes: Option<Vec<String>>,
    /// Notifications that arrived while a call waited for its response.
    pending: VecDeque<Notification>,
}

enum Incoming {
    Response(Response),
    Notification(Notification),
}

impl Connection {
    /// Connects over `transport` with `token` and performs `system.handshake`, naming this
    /// program as `client` (the caller supplies the name; the daemon records it).
    ///
    /// A computer whose protocol major version differs from this build's is refused with
    /// [`LinkError::IncompatibleProtocol`] and the link is dropped. A different minor version is
    /// accepted: see [`Connection::daemon_minor`] and [`Connection::supports`].
    pub async fn open(
        transport: &dyn Transport,
        token: &Token,
        client: Peer,
    ) -> Result<Self, LinkError> {
        let duplex = transport.connect(token).await?;
        let mut connection = Connection {
            duplex,
            next_id: 1,
            daemon: HandshakeResult {
                daemon: Peer {
                    name: String::new(),
                    version: String::new(),
                },
                protocol: PROTOCOL_VERSION,
                server: false,
                secrets_fallback: None,
            },
            scopes: None,
            pending: VecDeque::new(),
        };
        let params = serde_json::to_value(HandshakeParams {
            client,
            protocol: PROTOCOL_VERSION,
        })
        .map_err(protocol_error)?;
        let result = match connection.call_value("system.handshake", params).await {
            Ok(result) => result,
            Err(LinkError::Rpc(error)) if error.code == codes::INCOMPATIBLE_PROTOCOL => {
                return Err(LinkError::IncompatibleProtocol {
                    client: PROTOCOL_VERSION,
                    daemon: None,
                });
            }
            Err(error) => return Err(error),
        };
        connection.scopes = result
            .get("scopes")
            .and_then(|scopes| serde_json::from_value(scopes.clone()).ok());
        let daemon: HandshakeResult = serde_json::from_value(result).map_err(protocol_error)?;
        if !PROTOCOL_VERSION.is_compatible_with(daemon.protocol) {
            return Err(LinkError::IncompatibleProtocol {
                client: PROTOCOL_VERSION,
                daemon: Some(daemon.protocol),
            });
        }
        connection.daemon = daemon;
        Ok(connection)
    }

    /// What the computer reported in the handshake.
    pub fn daemon(&self) -> &HandshakeResult {
        &self.daemon
    }

    /// What this phone may do there, if the computer said.
    pub fn scopes(&self) -> Option<&[String]> {
        self.scopes.as_deref()
    }

    pub fn daemon_protocol(&self) -> ProtocolVersion {
        self.daemon.protocol
    }

    /// The computer's protocol minor version. An app hides a feature that needs a newer minor.
    pub fn daemon_minor(&self) -> u32 {
        self.daemon.protocol.minor
    }

    /// Whether the computer's protocol minor version is at least `minor`.
    pub fn supports(&self, minor: u32) -> bool {
        self.daemon.protocol.minor >= minor
    }

    /// Calls `method` and waits for its response. Notifications that arrive first are kept for
    /// [`Connection::next_notification`].
    pub async fn call_value(&mut self, method: &str, params: Value) -> Result<Value, LinkError> {
        let id = RequestId::Number(self.next_id);
        self.next_id += 1;
        let request = Request {
            jsonrpc: JsonRpcVersion,
            id: id.clone(),
            method: method.to_string(),
            params: Some(params),
        };
        let text = serde_json::to_string(&request).map_err(protocol_error)?;
        self.duplex.send(text).await?;
        let response = loop {
            match self.next_message().await? {
                Incoming::Response(response) => break response,
                Incoming::Notification(notification) => self.pending.push_back(notification),
            }
        };
        if response.id.as_ref() != Some(&id) {
            return Err(LinkError::Protocol(format!(
                "expected a reply to request {id:?}, got {:?}",
                response.id
            )));
        }
        match response.outcome {
            Outcome::Result(value) => Ok(value),
            Outcome::Error(error) => Err(LinkError::Rpc(error)),
        }
    }

    /// The next notification from the computer, in arrival order.
    pub async fn next_notification(&mut self) -> Result<Notification, LinkError> {
        if let Some(notification) = self.pending.pop_front() {
            return Ok(notification);
        }
        match self.next_message().await? {
            Incoming::Notification(notification) => Ok(notification),
            Incoming::Response(response) => Err(LinkError::Protocol(format!(
                "unexpected response to request {:?}",
                response.id
            ))),
        }
    }

    async fn next_message(&mut self) -> Result<Incoming, LinkError> {
        let frame = self.duplex.recv().await?.ok_or(LinkError::Closed)?;
        let value: Value = serde_json::from_str(&frame).map_err(protocol_error)?;
        if value.get("id").is_some() || value.get("method").is_none() {
            serde_json::from_value(value)
                .map(Incoming::Response)
                .map_err(protocol_error)
        } else {
            serde_json::from_value(value)
                .map(Incoming::Notification)
                .map_err(protocol_error)
        }
    }
}

fn protocol_error(error: serde_json::Error) -> LinkError {
    LinkError::Protocol(error.to_string())
}
