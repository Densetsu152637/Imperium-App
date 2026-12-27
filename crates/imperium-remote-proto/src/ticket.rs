//! Pairing and bound tickets, signed by the daemon's relay key.
//!
//! A ticket is `kind (1) || fields || signature (64)`:
//!
//! - pairing (kind 1): `addr (16) || SHA-256(proof) (32) || not_after (u64) || ticket_id (16)`;
//! - bound (kind 2): `addr (16) || phone relay public key (32) || not_after (u64) || ticket_id (16)`.
//!
//! The signature is of type `ticket-pairing` or `ticket-bound` over the fields. Times are Unix
//! seconds. No ticket carries scopes: the daemon enforces scopes.

use thiserror::Error;

use crate::codec::Reader;
use crate::keys::{
    ADDR_LEN, Addr, KEY_LEN, PairingProof, RelayPublicKey, RelaySigningKey, SIGNATURE_LEN,
};
use crate::limits::{
    BOUND_TICKET_LIFETIME_SECS, CLOCK_SKEW_SECS, PAIRING_TICKET_ISSUE_SECS,
    PAIRING_TICKET_LIFETIME_SECS,
};
use crate::sign::{self, SignatureType};
use crate::{DecodeError, random_bytes};

/// Length of a ticket id.
pub const TICKET_ID_LEN: usize = 16;

const KIND_PAIRING: u8 = 1;
const KIND_BOUND: u8 = 2;
const KIND_POOL: u8 = 3;
const KIND_POOL_PAIRING: u8 = 4;

/// Encoded length of either ticket kind (both have the same field sizes).
pub const TICKET_LEN: usize = 1 + ADDR_LEN + KEY_LEN + 8 + TICKET_ID_LEN + SIGNATURE_LEN;

/// What a ticket admits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketBody {
    /// One pairing connection, by a phone that shows the proof whose hash this is.
    Pairing {
        /// SHA-256 of the pairing proof.
        proof_hash: [u8; KEY_LEN],
    },
    /// Connections by the phone holding this relay key.
    Bound {
        /// The phone's relay public key.
        phone: RelayPublicKey,
    },
    /// Pool connections in one direction only: from the computer holding this relay key to the
    /// daemon the ticket names. The other direction needs a ticket the other daemon signed.
    Pool {
        /// The connecting computer's relay public key.
        computer: RelayPublicKey,
    },
    /// One pool pairing connection, by a computer that shows the proof whose hash this is.
    PoolPairing {
        /// SHA-256 of the pairing proof.
        proof_hash: [u8; KEY_LEN],
    },
}

/// A ticket as decoded from the wire. Its signature has not been checked: call
/// [`Ticket::verify`] before trusting any field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    /// The daemon address the ticket opens.
    pub addr: Addr,
    /// What the ticket admits.
    pub body: TicketBody,
    /// Unix seconds after which the ticket is refused.
    pub not_after: u64,
    /// A random id, unique per ticket.
    pub ticket_id: [u8; TICKET_ID_LEN],
    signature: [u8; SIGNATURE_LEN],
}

/// Why a ticket was refused. The relay answers every refusal with one generic error; these
/// variants are for tests and the daemon's own checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum TicketError {
    /// The ticket names another daemon.
    #[error("ticket is for another address")]
    WrongAddr,
    /// The signature does not verify under the daemon's key and the ticket's type.
    #[error("ticket signature invalid")]
    BadSignature,
    /// `not_after` has passed.
    #[error("ticket expired")]
    Expired,
    /// `not_after` is further away than the kind allows (see [`Ticket::verify`]).
    #[error("ticket lifetime too long")]
    LifetimeTooLong,
}

impl Ticket {
    /// Signs a pairing ticket issued at `now` (Unix seconds, the daemon's clock), with a fresh
    /// random `ticket_id` and `not_after = now +` [`PAIRING_TICKET_ISSUE_SECS`]: 4 minutes, a
    /// minute inside the relay's 5-minute cap, so a relay clock up to a minute behind still
    /// accepts it.
    #[must_use]
    pub fn pairing(daemon: &RelaySigningKey, proof: &PairingProof, now: u64) -> Self {
        Self::pairing_with_id(
            daemon,
            proof,
            now.saturating_add(PAIRING_TICKET_ISSUE_SECS),
            random_bytes(),
        )
    }

    /// Signs a bound ticket for the phone holding `phone`, with a fresh random `ticket_id`.
    #[must_use]
    pub fn bound(daemon: &RelaySigningKey, phone: RelayPublicKey, not_after: u64) -> Self {
        Self::bound_with_id(daemon, phone, not_after, random_bytes())
    }

    /// A pairing ticket with a caller-chosen `not_after` and `ticket_id`, for test vectors. The relay counts
    /// single use by id, so production code uses [`Ticket::pairing`].
    #[must_use]
    pub fn pairing_with_id(
        daemon: &RelaySigningKey,
        proof: &PairingProof,
        not_after: u64,
        ticket_id: [u8; TICKET_ID_LEN],
    ) -> Self {
        Self::signed(
            daemon,
            TicketBody::Pairing {
                proof_hash: proof.hash(),
            },
            not_after,
            ticket_id,
        )
    }

    /// [`Ticket::bound`] with a caller-chosen `ticket_id`, for test vectors.
    #[must_use]
    pub fn bound_with_id(
        daemon: &RelaySigningKey,
        phone: RelayPublicKey,
        not_after: u64,
        ticket_id: [u8; TICKET_ID_LEN],
    ) -> Self {
        Self::signed(daemon, TicketBody::Bound { phone }, not_after, ticket_id)
    }

    /// Signs a pool ticket for `computer` to connect to this daemon, lasting as long as a bound
    /// ticket.
    #[must_use]
    pub fn pool(daemon: &RelaySigningKey, computer: RelayPublicKey, now: u64) -> Self {
        Self::signed(
            daemon,
            TicketBody::Pool { computer },
            now.saturating_add(BOUND_TICKET_LIFETIME_SECS),
            random_bytes(),
        )
    }

    /// Signs a pool pairing ticket, lasting as long as a phone's pairing ticket.
    #[must_use]
    pub fn pool_pairing(daemon: &RelaySigningKey, proof: &PairingProof, now: u64) -> Self {
        Self::signed(
            daemon,
            TicketBody::PoolPairing {
                proof_hash: proof.hash(),
            },
            now.saturating_add(PAIRING_TICKET_ISSUE_SECS),
            random_bytes(),
        )
    }

    fn signed(
        daemon: &RelaySigningKey,
        body: TicketBody,
        not_after: u64,
        ticket_id: [u8; TICKET_ID_LEN],
    ) -> Self {
        let addr = Addr::of_daemon(&daemon.public());
        let mut ticket = Self {
            addr,
            body,
            not_after,
            ticket_id,
            signature: [0; SIGNATURE_LEN],
        };
        ticket.signature = sign::sign(daemon, ticket.signature_type(), &ticket.fields());
        ticket
    }

    fn signature_type(&self) -> SignatureType {
        match self.body {
            TicketBody::Pairing { .. } => SignatureType::TicketPairing,
            TicketBody::Bound { .. } => SignatureType::TicketBound,
            TicketBody::Pool { .. } => SignatureType::TicketPool,
            TicketBody::PoolPairing { .. } => SignatureType::TicketPoolPairing,
        }
    }

    /// How far past `now` the kind's `not_after` may lie: a pairing ticket its 5-minute lifetime
    /// and nothing more (remote-relay plan 3.2 grants clock skew only to bound tickets), a bound
    /// ticket 30 days plus [`CLOCK_SKEW_SECS`].
    fn max_ahead(&self) -> u64 {
        match self.body {
            TicketBody::Pairing { .. } | TicketBody::PoolPairing { .. } => {
                PAIRING_TICKET_LIFETIME_SECS
            }
            TicketBody::Bound { .. } | TicketBody::Pool { .. } => {
                BOUND_TICKET_LIFETIME_SECS + CLOCK_SKEW_SECS
            }
        }
    }

    /// The signed fields, without the kind byte or the signature.
    #[must_use]
    pub fn fields(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(TICKET_LEN);
        out.extend_from_slice(&self.addr.0);
        match &self.body {
            TicketBody::Pairing { proof_hash } | TicketBody::PoolPairing { proof_hash } => {
                out.extend_from_slice(proof_hash);
            }
            TicketBody::Bound { phone: key } | TicketBody::Pool { computer: key } => {
                out.extend_from_slice(&key.to_bytes());
            }
        }
        out.extend_from_slice(&self.not_after.to_be_bytes());
        out.extend_from_slice(&self.ticket_id);
        out
    }

    /// The signature bytes.
    #[must_use]
    pub fn signature(&self) -> &[u8; SIGNATURE_LEN] {
        &self.signature
    }

    /// Checks, in this order, that the ticket names `addr`, that its signature verifies under
    /// `daemon` and its own type, that it has not expired at `now`, and that its `not_after` is
    /// no further from `now` than its kind allows: 5 minutes for a pairing ticket, 30 days plus
    /// 5 minutes of clock skew for a bound ticket.
    pub fn verify(
        &self,
        daemon: &RelayPublicKey,
        addr: &Addr,
        now: u64,
    ) -> Result<(), TicketError> {
        if self.addr != *addr || Addr::of_daemon(daemon) != *addr {
            return Err(TicketError::WrongAddr);
        }
        if !sign::verify(
            daemon,
            self.signature_type(),
            &self.fields(),
            &self.signature,
        ) {
            return Err(TicketError::BadSignature);
        }
        if now > self.not_after {
            return Err(TicketError::Expired);
        }
        let ceiling = now.saturating_add(self.max_ahead());
        if self.not_after > ceiling {
            return Err(TicketError::LifetimeTooLong);
        }
        Ok(())
    }

    /// Encodes the ticket.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(TICKET_LEN);
        out.push(match self.body {
            TicketBody::Pairing { .. } => KIND_PAIRING,
            TicketBody::Bound { .. } => KIND_BOUND,
            TicketBody::Pool { .. } => KIND_POOL,
            TicketBody::PoolPairing { .. } => KIND_POOL_PAIRING,
        });
        out.extend_from_slice(&self.fields());
        out.extend_from_slice(&self.signature);
        out
    }

    /// Decodes exactly one ticket.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let ticket = Self::read(&mut r)?;
        r.finish()?;
        Ok(ticket)
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let kind = r.u8()?;
        let addr = Addr(r.array()?);
        let key: [u8; KEY_LEN] = r.array()?;
        let body = match kind {
            KIND_PAIRING => TicketBody::Pairing { proof_hash: key },
            KIND_BOUND => TicketBody::Bound {
                phone: RelayPublicKey::from_bytes(&key)?,
            },
            KIND_POOL => TicketBody::Pool {
                computer: RelayPublicKey::from_bytes(&key)?,
            },
            KIND_POOL_PAIRING => TicketBody::PoolPairing { proof_hash: key },
            other => {
                return Err(DecodeError::Unknown {
                    what: "ticket kind",
                    value: other.into(),
                });
            }
        };
        let not_after = r.u64()?;
        let ticket_id = r.array()?;
        let signature = r.array()?;
        Ok(Self {
            addr,
            body,
            not_after,
            ticket_id,
            signature,
        })
    }
}
