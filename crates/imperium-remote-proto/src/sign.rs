//! Domain-separated Ed25519 signatures.
//!
//! Every signature covers `"imperium-relay/v1/<type>" || 0x00 || fields`. A verifier names the
//! type it expects, so a signature of one type is never valid as another, and no signed message
//! is made only of bytes the relay chose (registration and connect include the signer's nonce).

use crate::keys::{RelayPublicKey, RelaySigningKey, SIGNATURE_LEN};

/// The kinds of signed message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureType {
    /// A daemon registering with the relay.
    Register,
    /// A phone connecting with a bound ticket.
    Connect,
    /// A pairing ticket.
    TicketPairing,
    /// A bound ticket.
    TicketBound,
    /// A daemon revoking a phone at the relay.
    Revoke,
    /// A daemon's push request.
    Push,
    /// A computer's answer to a permission request of a machine pool task.
    PoolDecision,
    /// A pool ticket for one computer.
    TicketPool,
    /// A pool pairing ticket.
    TicketPoolPairing,
    /// A computer's connect.
    ConnectComputer,
}

impl SignatureType {
    /// Every type, for cross-type tests.
    pub const ALL: [Self; 7] = [
        Self::Register,
        Self::Connect,
        Self::TicketPairing,
        Self::TicketBound,
        Self::Revoke,
        Self::Push,
        Self::PoolDecision,
    ];

    /// The machine pool's types, kept apart from the phone's published vectors.
    pub const POOL: [Self; 3] = [
        Self::TicketPool,
        Self::TicketPoolPairing,
        Self::ConnectComputer,
    ];

    /// The `<type>` label in the domain string.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Register => "register",
            Self::Connect => "connect",
            Self::TicketPairing => "ticket-pairing",
            Self::TicketBound => "ticket-bound",
            Self::Revoke => "revoke",
            Self::Push => "push",
            Self::PoolDecision => "pool-decision",
            Self::TicketPool => "ticket-pool",
            Self::TicketPoolPairing => "ticket-pool-pairing",
            Self::ConnectComputer => "connect-computer",
        }
    }

    /// The exact bytes signed for `fields` under this type.
    #[must_use]
    pub fn message(self, fields: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + fields.len());
        out.extend_from_slice(b"imperium-relay/v1/");
        out.extend_from_slice(self.label().as_bytes());
        out.push(0);
        out.extend_from_slice(fields);
        out
    }
}

/// Signs `fields` as a message of type `ty`.
#[must_use]
pub fn sign(key: &RelaySigningKey, ty: SignatureType, fields: &[u8]) -> [u8; SIGNATURE_LEN] {
    key.sign_raw(&ty.message(fields))
}

/// Whether `signature` is `key`'s signature over `fields` as a message of type `ty`.
#[must_use]
pub fn verify(
    key: &RelayPublicKey,
    ty: SignatureType,
    fields: &[u8],
    signature: &[u8; SIGNATURE_LEN],
) -> bool {
    key.verify_raw(&ty.message(fields), signature)
}
