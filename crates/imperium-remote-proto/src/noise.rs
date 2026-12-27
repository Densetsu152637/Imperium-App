//! The end-to-end Noise channel between a phone (initiator) and a daemon (responder).
//!
//! - Pairing: `Noise_IKpsk1_25519_ChaChaPoly_BLAKE2s`, with the PSK derived from the QR code's
//!   pairing secret. The PSK is mixed in at the end of message 1, so a responder rejects a
//!   message 1 made without it before it keeps any state or sends message 2.
//! - Bound (every later connection): `Noise_IK_25519_ChaChaPoly_BLAKE2s`.
//!
//! Through the relay, both sides set the prologue to `"imperium-remote/v1" || protocol_version
//! (u16) || addr (16) || peer_kind (1)`, so a session cannot be moved between daemons, kinds or
//! versions. On a direct path (LAN or overlay, where there may be no relay address at all: a QR
//! with no relay fields), the prologue is `"imperium-remote/v1/direct" || protocol_version (u16)
//! || peer_kind (1)`; a relay session and a direct session never share a prologue. Each end knows
//! which path it is on, so passing `None` for the address on a direct path and `Some` through the
//! relay keeps both ends in step, and rotating the relay key never breaks direct sessions.
//! Handshake payloads must be empty: nothing is acted on before the handshake completes.
//!
//! The responder learns the initiator's static key from message 1, but message 1 can be
//! replayed: a responder (and its channel) built from a replayed message 1 looks the same as a
//! fresh one until the peer's first transport message decrypts. [`Channel::is_confirmed`] says
//! whether that has happened; record a device or consume a pairing only once it is `true`.
//!
//! After the handshake, each application message is split into chunks. A chunk's plaintext is a
//! continuation flag (`0x01` more follows, `0x00` last) and up to [`MAX_CHUNK_PAYLOAD`] bytes;
//! each chunk is one Noise transport message, carried in one `data` frame. A sender may instead
//! pad ([`Channel::set_padding`]): flag `0x02` (more) or `0x03` (last), the payload length as a
//! big-endian `u16`, the payload, then zeros up to a transport message of a multiple of 256
//! bytes (or the Noise maximum). Every receiver accepts both forms. A reassembled
//! message is capped at [`MAX_REASSEMBLED`] bytes. Noise's implicit nonces mean a flipped,
//! dropped, reordered or replayed message fails to decrypt; the first failure poisons the
//! [`Channel`], which refuses all later traffic, so the caller must close the peer.

use thiserror::Error;
use zeroize::Zeroizing;

use crate::PROTOCOL_VERSION;
use crate::frame::PeerKind;
use crate::keys::{ADDR_LEN, Addr, KEY_LEN, NoiseKeypair, NoisePublicKey, Psk};
use crate::limits::{
    MAX_CHUNK_PAYLOAD, MAX_LARGE_REASSEMBLED, MAX_NOISE_MESSAGE, MAX_REASSEMBLED, NOISE_TAG_LEN,
};

/// The pairing handshake pattern.
pub const PAIRING_PATTERN: &str = "Noise_IKpsk1_25519_ChaChaPoly_BLAKE2s";

/// The bound handshake pattern.
pub const BOUND_PATTERN: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";

const PROLOGUE_LABEL: &[u8] = b"imperium-remote/v1";
const DIRECT_PROLOGUE_LABEL: &[u8] = b"imperium-remote/v1/direct";

const FLAG_LAST: u8 = 0x00;
const FLAG_MORE: u8 = 0x01;
const FLAG_PADDED_MORE: u8 = 0x02;
const FLAG_PADDED_LAST: u8 = 0x03;
/// Padded transport messages are a multiple of this, or the Noise maximum.
const PADDING_BUCKET: usize = 256;
/// A padded chunk also carries its length.
const MAX_PADDED_PAYLOAD: usize = MAX_CHUNK_PAYLOAD - 2;

/// Why a handshake or channel operation failed. Variants carry no key or message bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum NoiseError {
    /// A handshake message failed to authenticate: wrong PSK, wrong static key, another
    /// prologue, or tampering.
    #[error("handshake failed")]
    Handshake,
    /// A handshake message carried a payload; handshake payloads must be empty.
    #[error("handshake payload not allowed")]
    UnexpectedPayload,
    /// A transport message failed to decrypt (tampered, dropped, reordered or replayed).
    #[error("channel integrity failure")]
    Integrity,
    /// A message or chunk is over its limit.
    #[error("message too large")]
    TooLarge,
    /// A chunk's continuation flag is neither `0x00` nor `0x01`.
    #[error("invalid continuation flag")]
    BadFlag,
    /// The channel failed earlier and refuses all traffic.
    #[error("channel closed after an earlier failure")]
    Poisoned,
}

/// The handshake mode and, for pairing, the PSK.
#[derive(Debug, Clone, Copy)]
pub enum Mode<'a> {
    /// `IKpsk1` with this PSK.
    Pairing(&'a Psk),
    /// `IK`.
    Bound,
}

impl Mode<'_> {
    fn kind(self) -> PeerKind {
        match self {
            Self::Pairing(_) => PeerKind::Pairing,
            Self::Bound => PeerKind::Bound,
        }
    }

    fn pattern(self) -> &'static str {
        match self {
            Self::Pairing(_) => PAIRING_PATTERN,
            Self::Bound => BOUND_PATTERN,
        }
    }
}

/// The Noise prologue for a session with the daemon at relay address `addr`, or, for `None`, a
/// session on a direct path (LAN or overlay) with no relay address.
#[must_use]
pub fn prologue(addr: Option<&Addr>, kind: PeerKind) -> Vec<u8> {
    let mut out = Vec::with_capacity(DIRECT_PROLOGUE_LABEL.len() + 2 + ADDR_LEN + 1);
    match addr {
        Some(addr) => {
            out.extend_from_slice(PROLOGUE_LABEL);
            out.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
            out.extend_from_slice(&addr.0);
        }
        None => {
            out.extend_from_slice(DIRECT_PROLOGUE_LABEL);
            out.extend_from_slice(&PROTOCOL_VERSION.to_be_bytes());
        }
    }
    out.push(kind as u8);
    out
}

fn builder<'a>(
    mode: Mode<'a>,
    local: &'a NoiseKeypair,
    prologue: &'a [u8],
) -> Result<snow::Builder<'a>, NoiseError> {
    let params = mode.pattern().parse().map_err(|_| NoiseError::Handshake)?;
    let mut builder = snow::Builder::new(params)
        .local_private_key(local.private())
        .and_then(|b| b.prologue(prologue))
        .map_err(|_| NoiseError::Handshake)?;
    if let Mode::Pairing(psk) = mode {
        builder = builder
            .psk(1, psk.bytes())
            .map_err(|_| NoiseError::Handshake)?;
    }
    Ok(builder)
}

/// Reads a handshake message whose payload must be empty.
fn read_empty(state: &mut snow::HandshakeState, message: &[u8]) -> Result<(), NoiseError> {
    if message.len() > MAX_NOISE_MESSAGE {
        return Err(NoiseError::TooLarge);
    }
    let mut payload = Zeroizing::new(vec![0u8; MAX_NOISE_MESSAGE]);
    let len = state
        .read_message(message, &mut payload)
        .map_err(|_| NoiseError::Handshake)?;
    if len != 0 {
        return Err(NoiseError::UnexpectedPayload);
    }
    Ok(())
}

fn write_empty(state: &mut snow::HandshakeState) -> Result<Vec<u8>, NoiseError> {
    let mut out = vec![0u8; MAX_NOISE_MESSAGE];
    let len = state
        .write_message(&[], &mut out)
        .map_err(|_| NoiseError::Handshake)?;
    out.truncate(len);
    Ok(out)
}

/// The phone's side, between sending message 1 and receiving message 2.
pub struct Initiator {
    state: snow::HandshakeState,
}

impl std::fmt::Debug for Initiator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Initiator(<handshake>)")
    }
}

impl Initiator {
    /// Starts a handshake with the daemon whose Noise static key is `daemon`, through the relay
    /// at address `Some(addr)` or on a direct path (`None`). Returns the initiator and message 1.
    pub fn start(
        mode: Mode<'_>,
        local: &NoiseKeypair,
        daemon: &NoisePublicKey,
        addr: Option<&Addr>,
    ) -> Result<(Self, Vec<u8>), NoiseError> {
        let prologue = prologue(addr, mode.kind());
        let mut state = builder(mode, local, &prologue)?
            .remote_public_key(&daemon.0)
            .and_then(snow::Builder::build_initiator)
            .map_err(|_| NoiseError::Handshake)?;
        let message = write_empty(&mut state)?;
        Ok((Self { state }, message))
    }

    /// Reads message 2 and returns the established channel. Message 2 proves the daemon holds
    /// its static key and answered this message 1, so the channel is confirmed at once.
    pub fn finish(mut self, message: &[u8]) -> Result<Channel, NoiseError> {
        read_empty(&mut self.state, message)?;
        Channel::from_handshake(self.state, true)
    }
}

/// The daemon's side after reading a valid message 1, before answering. The caller checks
/// [`Responder::remote_static`] (for a bound peer, that it is a known device) and then calls
/// [`Responder::accept`], or drops the responder to refuse. Nothing has been sent yet.
pub struct Responder {
    state: snow::HandshakeState,
    remote: NoisePublicKey,
}

impl std::fmt::Debug for Responder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Responder")
            .field("remote", &self.remote)
            .finish_non_exhaustive()
    }
}

impl Responder {
    /// Reads message 1 on the path `addr` names (`Some` through the relay, `None` direct). For
    /// pairing, a message 1 made without the right PSK, for another daemon static key, or with
    /// another prologue fails here, before any state is kept.
    pub fn read(
        mode: Mode<'_>,
        local: &NoiseKeypair,
        addr: Option<&Addr>,
        message: &[u8],
    ) -> Result<Self, NoiseError> {
        let prologue = prologue(addr, mode.kind());
        let mut state = builder(mode, local, &prologue)?
            .build_responder()
            .map_err(|_| NoiseError::Handshake)?;
        read_empty(&mut state, message)?;
        let remote = remote_static(&state)?;
        Ok(Self { state, remote })
    }

    /// The initiator's Noise static key as message 1 states it. Message 1 can be replayed, so
    /// this proves only that the key's holder made some message 1 for this daemon, not that it
    /// is on the line now: decide whether to answer from it (a known device for a bound peer),
    /// but record a device or consume a pairing only after [`Channel::is_confirmed`].
    #[must_use]
    pub fn remote_static(&self) -> NoisePublicKey {
        self.remote
    }

    /// Writes message 2 and returns the established channel with it. The channel is not yet
    /// confirmed: see [`Channel::is_confirmed`].
    pub fn accept(mut self) -> Result<(Channel, Vec<u8>), NoiseError> {
        let message = write_empty(&mut self.state)?;
        Ok((Channel::from_handshake(self.state, false)?, message))
    }
}

fn remote_static(state: &snow::HandshakeState) -> Result<NoisePublicKey, NoiseError> {
    let bytes: [u8; KEY_LEN] = state
        .get_remote_static()
        .and_then(|s| s.try_into().ok())
        .ok_or(NoiseError::Handshake)?;
    Ok(NoisePublicKey(bytes))
}

/// An established channel: encrypts and decrypts application messages, with chunking and a
/// bounded reassembly buffer.
pub struct Channel {
    transport: snow::TransportState,
    remote: NoisePublicKey,
    handshake_hash: [u8; 32],
    pending: Zeroizing<Vec<u8>>,
    send_cap: usize,
    receive_cap: usize,
    poisoned: bool,
    confirmed: bool,
    padding: bool,
}

impl std::fmt::Debug for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channel")
            .field("remote", &self.remote)
            .field("poisoned", &self.poisoned)
            .field("confirmed", &self.confirmed)
            .finish_non_exhaustive()
    }
}

impl Channel {
    fn from_handshake(state: snow::HandshakeState, confirmed: bool) -> Result<Self, NoiseError> {
        let remote = remote_static(&state)?;
        let handshake_hash: [u8; 32] = state
            .get_handshake_hash()
            .try_into()
            .map_err(|_| NoiseError::Handshake)?;
        let transport = state
            .into_transport_mode()
            .map_err(|_| NoiseError::Handshake)?;
        Ok(Self {
            transport,
            remote,
            handshake_hash,
            pending: Zeroizing::new(Vec::new()),
            send_cap: MAX_REASSEMBLED,
            receive_cap: MAX_REASSEMBLED,
            poisoned: false,
            confirmed,
            padding: false,
        })
    }

    /// Sets the largest message [`Channel::seal`] takes, at most [`MAX_LARGE_REASSEMBLED`].
    pub fn set_send_cap(&mut self, cap: usize) {
        self.send_cap = cap.min(MAX_LARGE_REASSEMBLED);
    }

    /// Sets the largest message [`Channel::open`] reassembles, at most
    /// [`MAX_LARGE_REASSEMBLED`]. A daemon leaves this at [`MAX_REASSEMBLED`].
    pub fn set_receive_cap(&mut self, cap: usize) {
        self.receive_cap = cap.min(MAX_LARGE_REASSEMBLED);
    }

    /// The peer's Noise static key.
    #[must_use]
    pub fn remote_static(&self) -> NoisePublicKey {
        self.remote
    }

    /// The handshake hash, identical on both ends: a channel binding value.
    #[must_use]
    pub fn handshake_hash(&self) -> [u8; 32] {
        self.handshake_hash
    }

    /// Whether the peer has proven it holds the session keys: always on the initiator (message 2
    /// did that), and on the responder once a transport message from the peer has decrypted. A
    /// responder built from a replayed message 1 never gets there, because the replayer lacks
    /// the initiator's ephemeral key. The daemon records a device or consumes a pairing only
    /// when this is `true`.
    #[must_use]
    pub fn is_confirmed(&self) -> bool {
        self.confirmed
    }

    /// Pads what this end sends from now on, to hide message sizes. Off by default; it changes
    /// nothing about what this end accepts.
    pub fn set_padding(&mut self, on: bool) {
        self.padding = on;
    }

    /// Whether an earlier failure closed the channel.
    #[must_use]
    pub fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    fn fail<T>(&mut self, error: NoiseError) -> Result<T, NoiseError> {
        self.poisoned = true;
        self.pending.clear();
        Err(error)
    }

    /// Encrypts one application message of at most [`MAX_REASSEMBLED`] bytes into one or more
    /// Noise transport messages, in order. An empty message is one chunk.
    pub fn seal(&mut self, message: &[u8]) -> Result<Vec<Vec<u8>>, NoiseError> {
        if self.poisoned {
            return Err(NoiseError::Poisoned);
        }
        if message.len() > self.send_cap {
            return Err(NoiseError::TooLarge);
        }
        let (size, more, final_flag) = if self.padding {
            (MAX_PADDED_PAYLOAD, FLAG_PADDED_MORE, FLAG_PADDED_LAST)
        } else {
            (MAX_CHUNK_PAYLOAD, FLAG_MORE, FLAG_LAST)
        };
        let mut chunks: Vec<&[u8]> = message.chunks(size).collect();
        if chunks.is_empty() {
            chunks.push(&[]);
        }
        let last = chunks.len() - 1;
        let mut out = Vec::with_capacity(chunks.len());
        for (i, chunk) in chunks.into_iter().enumerate() {
            let flag = if i == last { final_flag } else { more };
            out.push(if self.padding {
                self.seal_chunk(flag, &pad(chunk))?
            } else {
                self.seal_chunk(flag, chunk)?
            });
        }
        Ok(out)
    }

    fn seal_chunk(&mut self, flag: u8, chunk: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let mut plaintext = Zeroizing::new(Vec::with_capacity(chunk.len() + 1));
        plaintext.push(flag);
        plaintext.extend_from_slice(chunk);
        let mut out = vec![0u8; MAX_NOISE_MESSAGE];
        match self.transport.write_message(&plaintext, &mut out) {
            Ok(len) => {
                out.truncate(len);
                Ok(out)
            }
            Err(_) => self.fail(NoiseError::TooLarge),
        }
    }

    /// Decrypts one Noise transport message. Returns the application message when this was its
    /// last chunk, or `None` when more chunks follow. Any failure poisons the channel.
    pub fn open(&mut self, message: &[u8]) -> Result<Option<Vec<u8>>, NoiseError> {
        if self.poisoned {
            return Err(NoiseError::Poisoned);
        }
        if message.len() > MAX_NOISE_MESSAGE {
            return self.fail(NoiseError::TooLarge);
        }
        let mut plaintext = Zeroizing::new(vec![0u8; MAX_NOISE_MESSAGE]);
        let Ok(len) = self.transport.read_message(message, &mut plaintext) else {
            return self.fail(NoiseError::Integrity);
        };
        // The peer encrypted under this session's keys: the handshake is confirmed even if the
        // plaintext then proves malformed.
        self.confirmed = true;
        let Some((&flag, chunk)) = plaintext[..len].split_first() else {
            return self.fail(NoiseError::BadFlag);
        };
        let chunk = match flag {
            FLAG_LAST | FLAG_MORE => chunk,
            FLAG_PADDED_LAST | FLAG_PADDED_MORE => match unpad(chunk) {
                Some(payload) => payload,
                None => return self.fail(NoiseError::BadFlag),
            },
            _ => return self.fail(NoiseError::BadFlag),
        };
        if self.pending.len() + chunk.len() > self.receive_cap {
            return self.fail(NoiseError::TooLarge);
        }
        self.pending.extend_from_slice(chunk);
        if flag == FLAG_MORE || flag == FLAG_PADDED_MORE {
            return Ok(None);
        }
        Ok(Some(std::mem::take(&mut *self.pending)))
    }
}

/// The body of a padded chunk, after its flag: length, payload and zeros, so that the flag, the
/// body and the tag together fill a bucket. `payload` is at most [`MAX_PADDED_PAYLOAD`] bytes.
fn pad(payload: &[u8]) -> Zeroizing<Vec<u8>> {
    let overhead = 1 + NOISE_TAG_LEN;
    let total = (overhead + 2 + payload.len())
        .next_multiple_of(PADDING_BUCKET)
        .min(MAX_NOISE_MESSAGE);
    let mut body = Zeroizing::new(Vec::with_capacity(total - overhead));
    // The caller's chunk size keeps the length within a `u16`.
    body.extend_from_slice(
        &u16::try_from(payload.len())
            .unwrap_or(u16::MAX)
            .to_be_bytes(),
    );
    body.extend_from_slice(payload);
    body.resize(total - overhead, 0);
    body
}

/// The payload of a padded chunk body, or `None` when it declares more than it holds.
fn unpad(body: &[u8]) -> Option<&[u8]> {
    let (length, rest) = body.split_first_chunk::<2>()?;
    rest.get(..usize::from(u16::from_be_bytes(*length)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{PairingSecret, RelaySigningKey};

    fn pair() -> (Channel, Channel) {
        let daemon = NoiseKeypair::generate();
        let phone = NoiseKeypair::generate();
        let addr = Addr::of_daemon(&RelaySigningKey::generate().public());
        let (init, m1) =
            Initiator::start(Mode::Bound, &phone, &daemon.public(), Some(&addr)).unwrap();
        let (resp, m2) = Responder::read(Mode::Bound, &daemon, Some(&addr), &m1)
            .unwrap()
            .accept()
            .unwrap();
        (init.finish(&m2).unwrap(), resp)
    }

    #[test]
    fn a_raised_cap_carries_a_large_reply_one_way_only() {
        let (mut phone, mut daemon) = pair();
        daemon.set_send_cap(usize::MAX);
        phone.set_receive_cap(MAX_LARGE_REASSEMBLED);
        let reply = vec![7u8; MAX_REASSEMBLED + 1];
        let mut whole = None;
        for chunk in daemon.seal(&reply).unwrap() {
            assert!(chunk.len() <= MAX_NOISE_MESSAGE);
            whole = phone.open(&chunk).unwrap();
        }
        assert_eq!(whole, Some(reply.clone()));
        assert!(daemon.seal(&vec![0; MAX_LARGE_REASSEMBLED + 1]).is_err());
        // The other direction keeps the default.
        assert!(phone.seal(&reply).is_err());
    }

    #[test]
    fn unknown_continuation_flag_poisons() {
        let (mut a, mut b) = pair();
        let msg = a.seal_chunk(0x04, b"x").unwrap();
        assert_eq!(b.open(&msg), Err(NoiseError::BadFlag));
        assert!(b.is_poisoned());
    }

    #[test]
    fn reassembly_over_the_cap_poisons() {
        let (mut a, mut b) = pair();
        let chunk = vec![7u8; MAX_CHUNK_PAYLOAD];
        let mut total = 0;
        loop {
            let msg = a.seal_chunk(FLAG_MORE, &chunk).unwrap();
            total += chunk.len();
            let result = b.open(&msg);
            if total > MAX_REASSEMBLED {
                assert_eq!(result, Err(NoiseError::TooLarge));
                break;
            }
            assert_eq!(result, Ok(None));
        }
        assert!(b.is_poisoned());
    }

    #[test]
    fn non_empty_handshake_payload_is_refused() {
        let daemon = NoiseKeypair::generate();
        let phone = NoiseKeypair::generate();
        let addr = Addr([3; ADDR_LEN]);
        let secret = PairingSecret::generate();
        let (psk, _) = secret.derive(&addr);
        let prologue = prologue(Some(&addr), PeerKind::Pairing);
        let mut state = builder(Mode::Pairing(&psk), &phone, &prologue)
            .unwrap()
            .remote_public_key(&daemon.public().0)
            .unwrap()
            .build_initiator()
            .unwrap();
        let mut m1 = vec![0u8; MAX_NOISE_MESSAGE];
        let len = state.write_message(b"0-rtt", &mut m1).unwrap();
        m1.truncate(len);
        let err = Responder::read(Mode::Pairing(&psk), &daemon, Some(&addr), &m1).unwrap_err();
        assert_eq!(err, NoiseError::UnexpectedPayload);
    }

    #[test]
    fn a_padded_chunk_declaring_more_than_it_holds_poisons() {
        for body in [&[][..], &[0], &[0, 2, b'x']] {
            let (mut a, mut b) = pair();
            let msg = a.seal_chunk(FLAG_PADDED_LAST, body).unwrap();
            assert_eq!(b.open(&msg), Err(NoiseError::BadFlag));
            assert!(b.is_poisoned());
        }
    }

    #[test]
    fn a_padded_body_is_length_payload_then_zeros() {
        let body = pad(b"hi");
        assert_eq!(&body[..4], &[0, 2, b'h', b'i']);
        assert!(body[4..].iter().all(|byte| *byte == 0));
        assert_eq!(body.len() + 1 + NOISE_TAG_LEN, PADDING_BUCKET);
    }
}
