//! Link messages outside the frame envelope: the challenge, daemon registration, phone connect,
//! the relay's answer, the daemon's revocation, and push requests (carried in `push` frames).
//!
//! Every message on a link is one WebSocket binary message. The first byte tells frames
//! (kinds 1 to 6, [`crate::frame`]) from control messages (tags `0x10` and up), so one decoder,
//! [`LinkMessage::decode`], reads anything a link carries.
//!
//! Registration: the relay sends [`Control::Challenge`]; the daemon answers with
//! [`Register`], signed over `relay_challenge || daemon_nonce || relay_host || addr`; the relay
//! answers [`Control::Accepted`] or [`Control::Refused`]. Connect is the same with
//! [`Connect`], which carries the target `addr` and a ticket, plus the pairing proof or, for a
//! bound ticket, a signature by the phone's relay key over
//! `relay_challenge || phone_nonce || relay_host || addr`. Account authentication happens
//! before this exchange, in the WebSocket upgrade, and is not part of this crate.

use std::net::{Ipv4Addr, Ipv6Addr};

use thiserror::Error;

use crate::DecodeError;
use crate::codec::{Reader, put_long_bytes, put_short_bytes};
use crate::frame::{Frame, FrameKind, PeerKind};
use crate::keys::{
    ADDR_LEN, Addr, KEY_LEN, PairingProof, RelayPublicKey, RelaySigningKey, SIGNATURE_LEN,
};
use crate::limits::{MAX_LINK_MESSAGE, MAX_PUSH_SEALED, MAX_RELAY_HOST};
use crate::random_bytes;
use crate::sign::{self, SignatureType};
use crate::ticket::{Ticket, TicketBody, TicketError};

/// Length of a challenge or a signer's nonce.
pub const NONCE_LEN: usize = 32;

/// Length of a push handle or a push opaque id.
pub const PUSH_ID_LEN: usize = 16;

const TAG_CHALLENGE: u8 = 0x10;
const TAG_REGISTER: u8 = 0x11;
const TAG_CONNECT: u8 = 0x12;
const TAG_ACCEPTED: u8 = 0x13;
const TAG_REFUSED: u8 = 0x14;
const TAG_REVOKE: u8 = 0x15;
const TAG_POOL_CAPPED: u8 = 0x19;
const TAG_PUSH_REGISTER: u8 = 0x16;
const TAG_PUSH_REGISTERED: u8 = 0x17;
const TAG_PUSH_UNREGISTER: u8 = 0x18;

/// The longest push token a phone may register (APNs and FCM tokens are far shorter).
pub const MAX_PUSH_TOKEN: usize = 512;

/// The platform push service a token belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PushPlatform {
    /// Apple Push Notification service.
    Apns = 1,
    /// Firebase Cloud Messaging.
    Fcm = 2,
}

const AUTH_PAIRING: u8 = 1;
const AUTH_BOUND: u8 = 2;
const AUTH_COMPUTER: u8 = 3;

/// The default `wss` port, left out of the canonical host.
const DEFAULT_PORT: u16 = 443;

/// The relay's host as both ends sign it, in one canonical spelling so the relay and its clients
/// always sign the same bytes: lowercase, no trailing dot, and a port only when it is not 443
/// (`relay.example.com`, `relay.example.com:8443`, `[2001:db8::1]:8443`). The name is letters,
/// digits, `-` and `.` (no empty label); an all-numeric name must be a dotted-quad IPv4
/// address with no leading zeros, kept as written; an IPv6 address is bracketed and written in
/// its RFC 5952 form (compressed, lowercase). The port is 1 to 65535 with no leading zero. At
/// most 253 bytes after canonicalisation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayHost(String);

impl RelayHost {
    /// The canonical form of `host`, or an error when it is not a valid host. Any spelling of
    /// the same host (`Relay.Example.COM.:443`) gives the same value.
    pub fn new(host: impl Into<String>) -> Result<Self, DecodeError> {
        const INVALID: DecodeError = DecodeError::Invalid("relay host");
        let host = host.into().to_ascii_lowercase();
        let (name, port) = if let Some(rest) = host.strip_prefix('[') {
            let (literal, after) = rest.split_once(']').ok_or(INVALID)?;
            let port = match after {
                "" => None,
                _ => Some(after.strip_prefix(':').ok_or(INVALID)?),
            };
            // RFC 5952 form: compressed, lowercase (std's Display), so `[2001:DB8:0::1]` and
            // `[2001:db8::1]` sign the same bytes. Zone ids are refused.
            let ip: Ipv6Addr = literal.parse().map_err(|_| INVALID)?;
            (format!("[{ip}]"), port)
        } else {
            let (name, port) = match host.split_once(':') {
                Some((name, port)) => (name, Some(port)),
                None => (host.as_str(), None),
            };
            let name = name.strip_suffix('.').unwrap_or(name);
            if name.is_empty()
                || name.split('.').any(str::is_empty)
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
            {
                return Err(INVALID);
            }
            // A name made only of digits and dots is an IPv4 address and must be a valid one in
            // dotted-quad form (std refuses leading zeros, which some resolvers read as octal).
            if name.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                let ip: Ipv4Addr = name.parse().map_err(|_| INVALID)?;
                if ip.to_string() != name {
                    return Err(INVALID);
                }
            }
            (name.to_owned(), port)
        };
        let port = match port {
            None => None,
            Some(digits) => {
                if digits.is_empty()
                    || digits.starts_with('0')
                    || !digits.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err(INVALID);
                }
                let port: u16 = digits.parse().map_err(|_| INVALID)?;
                (port != DEFAULT_PORT).then_some(port)
            }
        };
        let canonical = match port {
            Some(port) => format!("{name}:{port}"),
            None => name,
        };
        if canonical.len() > MAX_RELAY_HOST {
            return Err(DecodeError::TooLong {
                what: "relay host",
                len: canonical.len(),
                max: MAX_RELAY_HOST,
            });
        }
        Ok(Self(canonical))
    }

    /// The host as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn challenge_fields(
    challenge: &[u8; NONCE_LEN],
    nonce: &[u8; NONCE_LEN],
    host: &RelayHost,
    addr: &Addr,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 * NONCE_LEN + 1 + host.0.len() + ADDR_LEN);
    out.extend_from_slice(challenge);
    out.extend_from_slice(nonce);
    put_short_bytes(&mut out, host.0.as_bytes());
    out.extend_from_slice(&addr.0);
    out
}

/// A daemon's registration: its relay key, its nonce, and its signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Register {
    /// The daemon's relay public key.
    pub daemon: RelayPublicKey,
    /// The daemon's fresh nonce.
    pub nonce: [u8; NONCE_LEN],
    signature: [u8; SIGNATURE_LEN],
}

impl Register {
    /// Answers `challenge` from the relay at `host`, with a fresh random nonce.
    #[must_use]
    pub fn sign(key: &RelaySigningKey, challenge: &[u8; NONCE_LEN], host: &RelayHost) -> Self {
        Self::sign_with_nonce(key, challenge, host, random_bytes())
    }

    /// [`Register::sign`] with a caller-chosen nonce, for test vectors. The nonce must be fresh
    /// for every registration, so production code uses [`Register::sign`].
    #[must_use]
    pub fn sign_with_nonce(
        key: &RelaySigningKey,
        challenge: &[u8; NONCE_LEN],
        host: &RelayHost,
        nonce: [u8; NONCE_LEN],
    ) -> Self {
        let daemon = key.public();
        let fields = challenge_fields(challenge, &nonce, host, &Addr::of_daemon(&daemon));
        Self {
            daemon,
            nonce,
            signature: sign::sign(key, SignatureType::Register, &fields),
        }
    }

    /// The signature bytes.
    #[must_use]
    pub fn signature(&self) -> &[u8; SIGNATURE_LEN] {
        &self.signature
    }

    /// The daemon's address when the signature verifies against the challenge the relay sent
    /// and the relay's own host.
    #[must_use]
    pub fn verify(&self, challenge: &[u8; NONCE_LEN], host: &RelayHost) -> Option<Addr> {
        let addr = Addr::of_daemon(&self.daemon);
        let fields = challenge_fields(challenge, &self.nonce, host, &addr);
        sign::verify(
            &self.daemon,
            SignatureType::Register,
            &fields,
            &self.signature,
        )
        .then_some(addr)
    }
}

/// How a connecting phone proves it may use its ticket.
#[derive(Debug, PartialEq, Eq)]
pub enum ConnectAuth {
    /// The pairing proof derived from the QR code's secret.
    Pairing(PairingProof),
    /// A signature by the phone's relay key over the challenge.
    Bound {
        /// The phone's fresh nonce.
        nonce: [u8; NONCE_LEN],
        /// The signature.
        signature: [u8; SIGNATURE_LEN],
    },
    /// A signature by the connecting computer's relay key over the challenge.
    Computer {
        /// The computer's fresh nonce.
        nonce: [u8; NONCE_LEN],
        /// The signature.
        signature: [u8; SIGNATURE_LEN],
    },
}

impl Clone for ConnectAuth {
    fn clone(&self) -> Self {
        match self {
            Self::Pairing(proof) => Self::Pairing(PairingProof::from_bytes(&proof.to_bytes())),
            Self::Bound { nonce, signature } => Self::Bound {
                nonce: *nonce,
                signature: *signature,
            },
            Self::Computer { nonce, signature } => Self::Computer {
                nonce: *nonce,
                signature: *signature,
            },
        }
    }
}

/// A phone's connect request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connect {
    /// The daemon the phone wants.
    pub addr: Addr,
    /// The daemon-signed ticket.
    pub ticket: Ticket,
    /// The proof that goes with the ticket.
    pub auth: ConnectAuth,
}

/// Why a connect was refused. The relay answers every refusal with [`Control::Refused`] alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ConnectError {
    /// The ticket failed its checks.
    #[error(transparent)]
    Ticket(#[from] TicketError),
    /// The proof or signature does not match the ticket, or its kind does not.
    #[error("connect proof invalid")]
    BadProof,
}

impl Connect {
    /// A pairing connect.
    #[must_use]
    pub fn pairing(addr: Addr, ticket: Ticket, proof: PairingProof) -> Self {
        Self {
            addr,
            ticket,
            auth: ConnectAuth::Pairing(proof),
        }
    }

    /// A bound connect, signed by the phone's relay key, with a fresh random nonce.
    #[must_use]
    pub fn bound(
        phone: &RelaySigningKey,
        addr: Addr,
        ticket: Ticket,
        challenge: &[u8; NONCE_LEN],
        host: &RelayHost,
    ) -> Self {
        Self::bound_with_nonce(phone, addr, ticket, challenge, host, random_bytes())
    }

    /// [`Connect::bound`] with a caller-chosen nonce, for test vectors. The nonce must be fresh
    /// for every connect, so production code uses [`Connect::bound`].
    #[must_use]
    pub fn bound_with_nonce(
        phone: &RelaySigningKey,
        addr: Addr,
        ticket: Ticket,
        challenge: &[u8; NONCE_LEN],
        host: &RelayHost,
        nonce: [u8; NONCE_LEN],
    ) -> Self {
        let signature = sign::sign(
            phone,
            SignatureType::Connect,
            &challenge_fields(challenge, &nonce, host, &addr),
        );
        Self {
            addr,
            ticket,
            auth: ConnectAuth::Bound { nonce, signature },
        }
    }

    /// A paired computer's connect with its pool ticket, signed by its relay key.
    #[must_use]
    pub fn computer(
        computer: &RelaySigningKey,
        addr: Addr,
        ticket: Ticket,
        challenge: &[u8; NONCE_LEN],
        host: &RelayHost,
    ) -> Self {
        let nonce = random_bytes();
        let signature = sign::sign(
            computer,
            SignatureType::ConnectComputer,
            &challenge_fields(challenge, &nonce, host, &addr),
        );
        Self {
            addr,
            ticket,
            auth: ConnectAuth::Computer { nonce, signature },
        }
    }

    /// Whether this is a pool connect, which only the computer endpoint accepts.
    #[must_use]
    pub fn is_pool(&self) -> bool {
        matches!(
            self.ticket.body,
            TicketBody::Pool { .. } | TicketBody::PoolPairing { .. }
        )
    }

    /// The relay's stateless checks: the ticket against the daemon registered at `addr`, then
    /// the proof (compared in constant time) or the phone's signature over the challenge. The
    /// relay still checks single use of pairing tickets, revocation and the account.
    pub fn verify(
        &self,
        daemon: &RelayPublicKey,
        challenge: &[u8; NONCE_LEN],
        host: &RelayHost,
        now: u64,
    ) -> Result<PeerKind, ConnectError> {
        self.ticket.verify(daemon, &self.addr, now)?;
        match (&self.ticket.body, &self.auth) {
            (TicketBody::Pairing { proof_hash }, ConnectAuth::Pairing(proof)) => {
                if proof.matches_hash(proof_hash) {
                    Ok(PeerKind::Pairing)
                } else {
                    Err(ConnectError::BadProof)
                }
            }
            (TicketBody::Bound { phone }, ConnectAuth::Bound { nonce, signature }) => {
                let fields = challenge_fields(challenge, nonce, host, &self.addr);
                if sign::verify(phone, SignatureType::Connect, &fields, signature) {
                    Ok(PeerKind::Bound)
                } else {
                    Err(ConnectError::BadProof)
                }
            }
            (TicketBody::PoolPairing { proof_hash }, ConnectAuth::Pairing(proof))
                if proof.matches_hash(proof_hash) =>
            {
                Ok(PeerKind::Computer)
            }
            (TicketBody::Pool { computer }, ConnectAuth::Computer { nonce, signature }) => {
                let fields = challenge_fields(challenge, nonce, host, &self.addr);
                if sign::verify(computer, SignatureType::ConnectComputer, &fields, signature) {
                    Ok(PeerKind::Computer)
                } else {
                    Err(ConnectError::BadProof)
                }
            }
            _ => Err(ConnectError::BadProof),
        }
    }
}

/// A daemon's revocation of one phone: `addr || phone relay key || issued_at (u64)`, signed with
/// type `revoke`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revoke {
    /// The daemon's address.
    pub addr: Addr,
    /// The revoked phone's relay key.
    pub phone: RelayPublicKey,
    /// Unix seconds when the daemon revoked it.
    pub issued_at: u64,
    signature: [u8; SIGNATURE_LEN],
}

impl Revoke {
    /// Signs a revocation.
    #[must_use]
    pub fn sign(daemon: &RelaySigningKey, phone: RelayPublicKey, issued_at: u64) -> Self {
        let addr = Addr::of_daemon(&daemon.public());
        let mut revoke = Self {
            addr,
            phone,
            issued_at,
            signature: [0; SIGNATURE_LEN],
        };
        revoke.signature = sign::sign(daemon, SignatureType::Revoke, &revoke.fields());
        revoke
    }

    fn fields(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(ADDR_LEN + KEY_LEN + 8);
        out.extend_from_slice(&self.addr.0);
        out.extend_from_slice(&self.phone.to_bytes());
        out.extend_from_slice(&self.issued_at.to_be_bytes());
        out
    }

    /// The signature bytes.
    #[must_use]
    pub fn signature(&self) -> &[u8; SIGNATURE_LEN] {
        &self.signature
    }

    /// Whether `daemon` signed this revocation for its own address.
    #[must_use]
    pub fn verify(&self, daemon: &RelayPublicKey) -> bool {
        Addr::of_daemon(daemon) == self.addr
            && sign::verify(
                daemon,
                SignatureType::Revoke,
                &self.fields(),
                &self.signature,
            )
    }
}

/// Whether a push should alert the user or only wake the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PushKind {
    /// A visible notification.
    Alert = 1,
    /// A background wake.
    Wake = 2,
}

/// A daemon's push request: `addr || push_handle (16) || kind (1) || opaque_id (16) ||
/// sealed (u16 length, at most 256 bytes) || signature (64)`, signed with type `push`. `sealed`
/// is opaque here (the phone opens it with its push key); an empty `sealed` means none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushRequest {
    /// The daemon's address.
    pub addr: Addr,
    /// The relay's handle for the phone's push token.
    pub push_handle: [u8; PUSH_ID_LEN],
    /// Alert or wake.
    pub kind: PushKind,
    /// An id the phone uses to fetch details over the channel.
    pub opaque_id: [u8; PUSH_ID_LEN],
    /// The sealed title, at most [`MAX_PUSH_SEALED`] bytes; empty for none. Private, so it
    /// cannot grow past the limit after signing or decoding.
    sealed: Vec<u8>,
    signature: [u8; SIGNATURE_LEN],
}

impl PushRequest {
    /// Signs a push request, or refuses a `sealed` blob over [`MAX_PUSH_SEALED`] bytes.
    pub fn sign(
        daemon: &RelaySigningKey,
        push_handle: [u8; PUSH_ID_LEN],
        kind: PushKind,
        opaque_id: [u8; PUSH_ID_LEN],
        sealed: Vec<u8>,
    ) -> Result<Self, DecodeError> {
        if sealed.len() > MAX_PUSH_SEALED {
            return Err(DecodeError::TooLong {
                what: "sealed push",
                len: sealed.len(),
                max: MAX_PUSH_SEALED,
            });
        }
        let addr = Addr::of_daemon(&daemon.public());
        let mut request = Self {
            addr,
            push_handle,
            kind,
            opaque_id,
            sealed,
            signature: [0; SIGNATURE_LEN],
        };
        request.signature = sign::sign(daemon, SignatureType::Push, &request.fields());
        Ok(request)
    }

    fn fields(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(ADDR_LEN + 2 * PUSH_ID_LEN + 3 + self.sealed.len());
        out.extend_from_slice(&self.addr.0);
        out.extend_from_slice(&self.push_handle);
        out.push(self.kind as u8);
        out.extend_from_slice(&self.opaque_id);
        put_long_bytes(&mut out, &self.sealed);
        out
    }

    /// The sealed title, at most [`MAX_PUSH_SEALED`] bytes; empty for none.
    #[must_use]
    pub fn sealed(&self) -> &[u8] {
        &self.sealed
    }

    /// The signature bytes.
    #[must_use]
    pub fn signature(&self) -> &[u8; SIGNATURE_LEN] {
        &self.signature
    }

    /// Whether `daemon` signed this request for its own address.
    #[must_use]
    pub fn verify(&self, daemon: &RelayPublicKey) -> bool {
        Addr::of_daemon(daemon) == self.addr
            && sign::verify(daemon, SignatureType::Push, &self.fields(), &self.signature)
    }

    /// The `push` frame body.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.fields();
        out.extend_from_slice(&self.signature);
        out
    }

    /// Decodes a `push` frame body.
    pub fn decode(body: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(body);
        let addr = Addr(r.array()?);
        let push_handle = r.array()?;
        let kind = match r.u8()? {
            1 => PushKind::Alert,
            2 => PushKind::Wake,
            other => {
                return Err(DecodeError::Unknown {
                    what: "push kind",
                    value: other.into(),
                });
            }
        };
        let opaque_id = r.array()?;
        let sealed = r.long_bytes("sealed push", MAX_PUSH_SEALED)?.to_vec();
        let signature = r.array()?;
        r.finish()?;
        Ok(Self {
            addr,
            push_handle,
            kind,
            opaque_id,
            sealed,
            signature,
        })
    }
}

/// A control message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// Relay to client: the challenge to sign.
    Challenge([u8; NONCE_LEN]),
    /// Daemon to relay.
    Register(Register),
    /// Phone to relay.
    Connect(Connect),
    /// Relay to client: registration or connect accepted.
    Accepted,
    /// Relay to client: refused, with no reason (the link then closes).
    Refused,
    /// Daemon to relay.
    Revoke(Revoke),
    /// Relay to a connecting computer: this month's pool byte cap is used up (the link then
    /// closes).
    PoolCapped,
    /// Phone to relay: register this platform push token (1 to [`MAX_PUSH_TOKEN`] bytes).
    PushRegister {
        /// Which push service the token is for.
        platform: PushPlatform,
        /// The platform's token. A secret: never logged.
        token: Vec<u8>,
    },
    /// Relay to phone: the handle that stands for the token.
    PushRegistered {
        /// Random, and meaningless without the relay.
        handle: [u8; PUSH_ID_LEN],
    },
    /// Phone to relay: forget this handle and its token.
    PushUnregister {
        /// The handle from [`Control::PushRegistered`].
        handle: [u8; PUSH_ID_LEN],
    },
}

impl Control {
    /// Encodes the message.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Challenge(challenge) => {
                out.push(TAG_CHALLENGE);
                out.extend_from_slice(challenge);
            }
            Self::Register(register) => {
                out.push(TAG_REGISTER);
                out.extend_from_slice(&register.daemon.to_bytes());
                out.extend_from_slice(&register.nonce);
                out.extend_from_slice(&register.signature);
            }
            Self::Connect(connect) => {
                out.push(TAG_CONNECT);
                out.extend_from_slice(&connect.addr.0);
                out.extend_from_slice(&connect.ticket.encode());
                match &connect.auth {
                    ConnectAuth::Pairing(proof) => {
                        out.push(AUTH_PAIRING);
                        out.extend_from_slice(proof.to_bytes().as_slice());
                    }
                    ConnectAuth::Computer { nonce, signature } => {
                        out.push(AUTH_COMPUTER);
                        out.extend_from_slice(nonce);
                        out.extend_from_slice(signature);
                    }
                    ConnectAuth::Bound { nonce, signature } => {
                        out.push(AUTH_BOUND);
                        out.extend_from_slice(nonce);
                        out.extend_from_slice(signature);
                    }
                }
            }
            Self::Accepted => out.push(TAG_ACCEPTED),
            Self::Refused => out.push(TAG_REFUSED),
            Self::PoolCapped => out.push(TAG_POOL_CAPPED),
            Self::Revoke(revoke) => {
                out.push(TAG_REVOKE);
                out.extend_from_slice(&revoke.fields());
                out.extend_from_slice(&revoke.signature);
            }
            Self::PushRegister { platform, token } => {
                out.push(TAG_PUSH_REGISTER);
                out.push(*platform as u8);
                // An over-long token is refused by the reader.
                put_long_bytes(&mut out, &token[..token.len().min(MAX_PUSH_TOKEN + 1)]);
            }
            Self::PushRegistered { handle } => {
                out.push(TAG_PUSH_REGISTERED);
                out.extend_from_slice(handle);
            }
            Self::PushUnregister { handle } => {
                out.push(TAG_PUSH_UNREGISTER);
                out.extend_from_slice(handle);
            }
        }
        out
    }

    fn read(tag: u8, r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(match tag {
            TAG_CHALLENGE => Self::Challenge(r.array()?),
            TAG_REGISTER => {
                let daemon = RelayPublicKey::from_bytes(&r.array()?)?;
                Self::Register(Register {
                    daemon,
                    nonce: r.array()?,
                    signature: r.array()?,
                })
            }
            TAG_CONNECT => {
                let addr = Addr(r.array()?);
                let ticket = Ticket::read(r)?;
                let auth = match r.u8()? {
                    AUTH_PAIRING => ConnectAuth::Pairing(PairingProof::from_bytes(&r.array()?)),
                    AUTH_BOUND => ConnectAuth::Bound {
                        nonce: r.array()?,
                        signature: r.array()?,
                    },
                    AUTH_COMPUTER => ConnectAuth::Computer {
                        nonce: r.array()?,
                        signature: r.array()?,
                    },
                    other => {
                        return Err(DecodeError::Unknown {
                            what: "connect auth",
                            value: other.into(),
                        });
                    }
                };
                Self::Connect(Connect { addr, ticket, auth })
            }
            TAG_ACCEPTED => Self::Accepted,
            TAG_REFUSED => Self::Refused,
            TAG_POOL_CAPPED => Self::PoolCapped,
            TAG_REVOKE => {
                let addr = Addr(r.array()?);
                let phone = RelayPublicKey::from_bytes(&r.array()?)?;
                Self::Revoke(Revoke {
                    addr,
                    phone,
                    issued_at: r.u64()?,
                    signature: r.array()?,
                })
            }
            TAG_PUSH_REGISTER => {
                let platform = match r.u8()? {
                    1 => PushPlatform::Apns,
                    2 => PushPlatform::Fcm,
                    other => {
                        return Err(DecodeError::Unknown {
                            what: "push platform",
                            value: other.into(),
                        });
                    }
                };
                let token = r.long_bytes("push token", MAX_PUSH_TOKEN)?.to_vec();
                if token.is_empty() {
                    return Err(DecodeError::Invalid("push token"));
                }
                Self::PushRegister { platform, token }
            }
            TAG_PUSH_REGISTERED => Self::PushRegistered { handle: r.array()? },
            TAG_PUSH_UNREGISTER => Self::PushUnregister { handle: r.array()? },
            other => {
                return Err(DecodeError::Unknown {
                    what: "link message tag",
                    value: other.into(),
                });
            }
        })
    }
}

/// Anything a link carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkMessage {
    /// A relay frame.
    Frame(Frame),
    /// A control message (boxed: it is much larger than a frame header).
    Control(Box<Control>),
}

impl LinkMessage {
    /// Decodes one link message, refusing input over [`MAX_LINK_MESSAGE`] bytes before reading.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() > MAX_LINK_MESSAGE {
            return Err(DecodeError::TooLong {
                what: "link message",
                len: bytes.len(),
                max: MAX_LINK_MESSAGE,
            });
        }
        let first = *bytes.first().ok_or(DecodeError::Truncated)?;
        if FrameKind::from_u8(first).is_some() {
            return Frame::decode(bytes).map(Self::Frame);
        }
        let mut r = Reader::new(&bytes[1..]);
        let control = Control::read(first, &mut r)?;
        r.finish()?;
        Ok(Self::Control(Box::new(control)))
    }

    /// Encodes the message.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::Frame(frame) => frame.encode(),
            Self::Control(control) => control.encode(),
        }
    }
}
