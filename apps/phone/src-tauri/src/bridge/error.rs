use imperium_phone_link::LinkError;
use imperium_protocol::jsonrpc::ErrorObject;
use serde::Serialize;

/// What kind of failure the page is told about, so it can offer the right next step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The computer answered the call with an error (`rpc` holds it).
    Rpc,
    /// The computer cannot be reached now; the link keeps trying.
    Offline,
    /// The computer refused this phone, or it was never paired: pair again.
    Unpaired,
    /// The computer's key is not the paired one: pair again. There is no way to accept the key.
    CertificateChanged,
    /// The computer refused the pairing code.
    PairingRefused,
    /// What the user entered cannot be used.
    Invalid,
    /// The phone could not read or write its own storage.
    Storage,
    /// The app lock stopped the call: nothing was sent.
    Locked,
    /// Anything else; trying the same thing again does not help.
    Failed,
}

/// A failure as the page sees it. It is built from errors that cannot hold the device token.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BridgeError {
    pub kind: ErrorKind,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rpc: Option<ErrorObject>,
}

impl BridgeError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        BridgeError {
            kind,
            message: message.into(),
            rpc: None,
        }
    }

    pub fn offline() -> Self {
        BridgeError::new(ErrorKind::Offline, "this computer is not connected")
    }

    pub fn unknown_computer() -> Self {
        BridgeError::new(ErrorKind::Unpaired, LinkError::NotPaired.to_string())
    }
}

impl From<LinkError> for BridgeError {
    fn from(error: LinkError) -> Self {
        let kind = match &error {
            LinkError::Rpc(_) => ErrorKind::Rpc,
            LinkError::PinMismatch => ErrorKind::CertificateChanged,
            LinkError::Unauthorized | LinkError::NotPaired => ErrorKind::Unpaired,
            LinkError::PairingRefused(_) => ErrorKind::PairingRefused,
            LinkError::InvalidUrl(_) => ErrorKind::Invalid,
            LinkError::Credential(_) => ErrorKind::Storage,
            retryable if retryable.is_retryable() => ErrorKind::Offline,
            _ => ErrorKind::Failed,
        };
        let message = error.to_string();
        match error {
            LinkError::Rpc(object) => BridgeError {
                kind,
                message: object.message.clone(),
                rpc: Some(object),
            },
            _ => BridgeError::new(kind, message),
        }
    }
}
