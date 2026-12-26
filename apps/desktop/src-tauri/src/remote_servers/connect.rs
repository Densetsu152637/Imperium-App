//! Authenticated server attachments. Every open resolves the profile and verifies its identity
//! again before forwarding any application requests.

use std::sync::Arc;
use std::time::Duration;

use imperium_client::{Client, ClientError, TlsFailure, launch};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::methods::{LeaseKind, Peer};
use serde_json::Value;

use super::records::{self, ServerProfile, Target};

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(24);
pub(super) const CONNECT_ERROR: &str =
    "Could not authenticate to the server. Check its address, credential and daemon status.";

pub(super) struct Connection {
    pub(super) client: Client,
    pub(super) credential: Arc<str>,
    #[cfg(unix)]
    pub(super) tunnel: Option<super::ssh::Tunnel>,
}

pub(super) async fn open(
    name: String,
    version: String,
    hold_lease: bool,
) -> Result<Connection, &'static str> {
    let profile = tokio::task::spawn_blocking(move || records::load(&name))
        .await
        .map_err(|_| CONNECT_ERROR)??;
    let peer = Peer {
        name: "imperium-desktop".into(),
        version,
    };
    let lease = hold_lease.then(|| launch::LeaseRequest {
        kind: LeaseKind::Desktop,
        label: "Imperium Desktop".into(),
        pid: None,
    });
    match profile.target {
        Target::Tls { .. } => open_tls(profile, peer, lease).await,
        Target::Ssh {
            destination,
            folder,
        } => open_ssh(&destination, &folder, peer, lease).await,
    }
}

async fn open_tls(
    profile: ServerProfile,
    peer: Peer,
    lease: Option<launch::LeaseRequest>,
) -> Result<Connection, &'static str> {
    // The bearer is looked up for this profile's own address and pin, and sent only there.
    let (profile, token) = tokio::task::spawn_blocking(move || {
        let token = records::tls_token(&profile);
        (profile, token)
    })
    .await
    .map_err(|_| CONNECT_ERROR)?;
    let token = token?;
    let Target::Tls { url, pin } = profile.target else {
        return Err(CONNECT_ERROR);
    };
    let pin = pin
        .parse()
        .map_err(|_| "The saved server key pin is invalid.")?;
    let endpoint = DaemonEndpoint {
        url,
        token,
        pid: 0,
        protocol: PROTOCOL_VERSION,
        socket: None,
    };
    let (client, endpoint) = launch::attach_to(endpoint, Some(pin), peer, lease)
        .await
        .map_err(connection_error)?;
    Ok(Connection {
        client,
        credential: endpoint.token.into(),
        #[cfg(unix)]
        tunnel: None,
    })
}

#[cfg(unix)]
async fn open_ssh(
    destination: &str,
    folder: &str,
    peer: Peer,
    lease: Option<launch::LeaseRequest>,
) -> Result<Connection, &'static str> {
    let (tunnel, endpoint) = super::ssh::Tunnel::open(destination, folder).await?;
    let (client, endpoint) = launch::attach_to(endpoint, None, peer, lease)
        .await
        .map_err(connection_error)?;
    Ok(Connection {
        client,
        credential: endpoint.token.into(),
        tunnel: Some(tunnel),
    })
}

#[cfg(not(unix))]
async fn open_ssh(
    _destination: &str,
    _folder: &str,
    _peer: Peer,
    _lease: Option<launch::LeaseRequest>,
) -> Result<Connection, &'static str> {
    Err("SSH server sockets require a Unix desktop. Use pinned TLS here.")
}

fn connection_error(error: ClientError) -> &'static str {
    match error {
        ClientError::Tls(TlsFailure::PinMismatch) => {
            "The server key does not match the saved pin. No credential was sent."
        }
        ClientError::Tls(_) => {
            "The TLS identity check did not complete. Check the server's address and pin."
        }
        _ => CONNECT_ERROR,
    }
}

pub(super) fn contains_credential(value: &Value, credential: &str) -> bool {
    match value {
        Value::String(text) => text.contains(credential),
        Value::Array(items) => items
            .iter()
            .any(|item| contains_credential(item, credential)),
        Value::Object(entries) => entries
            .iter()
            .any(|(key, item)| key.contains(credential) || contains_credential(item, credential)),
        _ => false,
    }
}

pub(super) fn checked_value(
    value: impl serde::Serialize,
    credential: &str,
) -> Result<Value, &'static str> {
    let value = serde_json::to_value(value).map_err(|_| "The server sent an invalid reply.")?;
    if contains_credential(&value, credential) {
        return Err(
            "The server reply was withheld because it contained the connection credential.",
        );
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renderer_payloads_refuse_a_credential_in_an_event_answer_or_key() {
        let credential = "synthetic-session-secret";
        for message in [
            json!({"method": "update", "params": [format!("received {credential}")]}),
            json!({"result": {(credential): 4}}),
            json!({"code": -32602, "data": {"name": credential}}),
        ] {
            let error = checked_value(message, credential).unwrap_err();
            assert!(!error.contains(credential));
        }
        assert_eq!(
            checked_value(json!({"server": true}), credential).unwrap(),
            json!({"server": true})
        );
    }

    #[test]
    fn a_wrong_pin_has_a_safe_distinct_diagnostic() {
        assert_eq!(
            connection_error(ClientError::Tls(TlsFailure::PinMismatch)),
            "The server key does not match the saved pin. No credential was sent."
        );
    }
}
