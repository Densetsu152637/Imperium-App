//! The relay envelope: `Frame { kind: u8, peer_id: u32, len: u16, body: [u8; len] }`, all
//! integers big-endian, one frame per WebSocket binary message.
//!
//! [`Frame`] is the raw envelope the relay copies; [`RelayMessage`] is the typed view that
//! checks each kind's body. `peer_id` 0 addresses the link itself (link pings, push requests).

use crate::DecodeError;
use crate::codec::Reader;
use crate::control::PushRequest;
use crate::limits::{FRAME_HEADER_LEN, MAX_CREDIT_GRANT, MAX_FRAME_BODY, MAX_FRAME_LEN};

/// The frame kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    /// Relay to daemon: a phone opened a peer.
    Open = 1,
    /// One Noise message, either direction.
    Data = 2,
    /// The peer (or, with peer id 0, the link) is closing.
    Close = 3,
    /// A flow-control credit grant.
    Credit = 4,
    /// A keepalive.
    Ping = 5,
    /// Daemon to relay: a push request.
    Push = 6,
}

impl FrameKind {
    /// The kind for a leading byte, if any.
    #[must_use]
    pub fn from_u8(value: u8) -> Option<Self> {
        Some(match value {
            1 => Self::Open,
            2 => Self::Data,
            3 => Self::Close,
            4 => Self::Credit,
            5 => Self::Ping,
            6 => Self::Push,
            _ => return None,
        })
    }
}

/// A frame whose body is at most [`MAX_FRAME_BODY`] bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    kind: FrameKind,
    peer_id: u32,
    body: Vec<u8>,
}

impl Frame {
    /// A frame, or an error when `body` is longer than [`MAX_FRAME_BODY`].
    pub fn new(kind: FrameKind, peer_id: u32, body: Vec<u8>) -> Result<Self, DecodeError> {
        if body.len() > MAX_FRAME_BODY {
            return Err(DecodeError::TooLong {
                what: "frame body",
                len: body.len(),
                max: MAX_FRAME_BODY,
            });
        }
        Ok(Self {
            kind,
            peer_id,
            body,
        })
    }

    /// The kind.
    #[must_use]
    pub fn kind(&self) -> FrameKind {
        self.kind
    }

    /// The peer id.
    #[must_use]
    pub fn peer_id(&self) -> u32 {
        self.peer_id
    }

    /// The body.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// The same frame addressed to another peer (the relay rewrites peer ids).
    #[must_use]
    pub fn with_peer_id(mut self, peer_id: u32) -> Self {
        self.peer_id = peer_id;
        self
    }

    /// Encodes the frame.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FRAME_HEADER_LEN + self.body.len());
        out.push(self.kind as u8);
        out.extend_from_slice(&self.peer_id.to_be_bytes());
        let len = u16::try_from(self.body.len()).expect("constructor bounds the body to u16");
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&self.body);
        out
    }

    /// Decodes exactly one frame. Input longer than [`MAX_FRAME_LEN`] is refused before it is
    /// read, and the `len` field must match the bytes that follow it.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() > MAX_FRAME_LEN {
            return Err(DecodeError::TooLong {
                what: "frame",
                len: bytes.len(),
                max: MAX_FRAME_LEN,
            });
        }
        let mut r = Reader::new(bytes);
        let kind_byte = r.u8()?;
        let kind = FrameKind::from_u8(kind_byte).ok_or(DecodeError::Unknown {
            what: "frame kind",
            value: kind_byte.into(),
        })?;
        let peer_id = r.u32()?;
        let len = usize::from(r.u16()?);
        let body = r.bytes(len)?.to_vec();
        r.finish()?;
        Ok(Self {
            kind,
            peer_id,
            body,
        })
    }
}

/// Which handshake a peer opened with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PeerKind {
    /// A phone pairing with a pairing ticket; the handshake is `IKpsk1`.
    Pairing = 1,
    /// A paired phone with a bound ticket; the handshake is `IK`.
    Bound = 2,
    /// Another computer of the same account, for the machine pool. A daemon that does not pool
    /// over the relay closes such a peer.
    Computer = 3,
}

impl PeerKind {
    pub(crate) fn from_u8(value: u8) -> Result<Self, DecodeError> {
        match value {
            1 => Ok(Self::Pairing),
            2 => Ok(Self::Bound),
            3 => Ok(Self::Computer),
            other => Err(DecodeError::Unknown {
                what: "peer kind",
                value: other.into(),
            }),
        }
    }
}

/// Why a peer or link is closing. Body: `code (u16)`, plus `reconnect_after_ms (u32)` for
/// [`CloseReason::Reconnect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// An orderly close.
    Normal,
    /// A refusal or failure with no further detail (the relay never says which check failed).
    Error,
    /// The relay is draining; reconnect after this many milliseconds.
    Reconnect {
        /// The delay before reconnecting.
        after_ms: u32,
    },
    /// The account passed a fair-use ceiling.
    FairUse,
    /// The account's relay subscription ended.
    SubscriptionEnded,
    /// The daemon revoked this phone.
    Revoked,
    /// A Noise message failed to authenticate or arrived out of order.
    Integrity,
    /// A handshake, credit window or idle timer ran out.
    Timeout,
}

impl CloseReason {
    fn encode(self) -> Vec<u8> {
        let (code, extra): (u16, Option<u32>) = match self {
            Self::Normal => (0, None),
            Self::Error => (1, None),
            Self::Reconnect { after_ms } => (2, Some(after_ms)),
            Self::FairUse => (3, None),
            Self::SubscriptionEnded => (4, None),
            Self::Revoked => (5, None),
            Self::Integrity => (6, None),
            Self::Timeout => (7, None),
        };
        let mut out = code.to_be_bytes().to_vec();
        if let Some(extra) = extra {
            out.extend_from_slice(&extra.to_be_bytes());
        }
        out
    }

    fn decode(body: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(body);
        let reason = match r.u16()? {
            0 => Self::Normal,
            1 => Self::Error,
            2 => Self::Reconnect { after_ms: r.u32()? },
            3 => Self::FairUse,
            4 => Self::SubscriptionEnded,
            5 => Self::Revoked,
            6 => Self::Integrity,
            7 => Self::Timeout,
            other => {
                return Err(DecodeError::Unknown {
                    what: "close code",
                    value: other,
                });
            }
        };
        r.finish()?;
        Ok(reason)
    }
}

/// A frame with its body checked against its kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayMessage {
    /// Relay to daemon: peer `peer_id` opened with this kind. Body: kind (1 byte).
    Open {
        /// The new peer.
        peer_id: u32,
        /// Its handshake kind.
        kind: PeerKind,
    },
    /// One Noise message (handshake or transport); never empty.
    Data {
        /// The peer.
        peer_id: u32,
        /// The Noise message.
        message: Vec<u8>,
    },
    /// A close.
    Close {
        /// The peer, or 0 for the whole link.
        peer_id: u32,
        /// Why.
        reason: CloseReason,
    },
    /// A credit grant of `bytes` (1 to [`MAX_CREDIT_GRANT`]). Body: `bytes (u32)`.
    Credit {
        /// The peer.
        peer_id: u32,
        /// Bytes granted.
        bytes: u32,
    },
    /// A keepalive; empty body.
    Ping {
        /// The peer, or 0 for the link.
        peer_id: u32,
    },
    /// A push request; peer id 0.
    Push(PushRequest),
}

impl RelayMessage {
    /// The frame carrying this message.
    pub fn to_frame(&self) -> Result<Frame, DecodeError> {
        match self {
            Self::Open { peer_id, kind } => {
                Frame::new(FrameKind::Open, *peer_id, vec![*kind as u8])
            }
            Self::Data { peer_id, message } => {
                if message.is_empty() {
                    return Err(DecodeError::Invalid("empty data frame"));
                }
                Frame::new(FrameKind::Data, *peer_id, message.clone())
            }
            Self::Close { peer_id, reason } => {
                Frame::new(FrameKind::Close, *peer_id, reason.encode())
            }
            Self::Credit { peer_id, bytes } => {
                check_credit(*bytes)?;
                Frame::new(FrameKind::Credit, *peer_id, bytes.to_be_bytes().to_vec())
            }
            Self::Ping { peer_id } => Frame::new(FrameKind::Ping, *peer_id, Vec::new()),
            Self::Push(request) => Frame::new(FrameKind::Push, 0, request.encode()),
        }
    }

    /// Encodes the message as a frame.
    pub fn encode(&self) -> Result<Vec<u8>, DecodeError> {
        Ok(self.to_frame()?.encode())
    }

    /// Checks a frame's body against its kind.
    pub fn from_frame(frame: &Frame) -> Result<Self, DecodeError> {
        let peer_id = frame.peer_id;
        let body = frame.body.as_slice();
        Ok(match frame.kind {
            FrameKind::Open => {
                let mut r = Reader::new(body);
                let kind = PeerKind::from_u8(r.u8()?)?;
                r.finish()?;
                Self::Open { peer_id, kind }
            }
            FrameKind::Data => {
                if body.is_empty() {
                    return Err(DecodeError::Invalid("empty data frame"));
                }
                Self::Data {
                    peer_id,
                    message: body.to_vec(),
                }
            }
            FrameKind::Close => Self::Close {
                peer_id,
                reason: CloseReason::decode(body)?,
            },
            FrameKind::Credit => {
                let mut r = Reader::new(body);
                let bytes = r.u32()?;
                r.finish()?;
                check_credit(bytes)?;
                Self::Credit { peer_id, bytes }
            }
            FrameKind::Ping => {
                if !body.is_empty() {
                    return Err(DecodeError::TrailingBytes);
                }
                Self::Ping { peer_id }
            }
            FrameKind::Push => {
                if peer_id != 0 {
                    return Err(DecodeError::Invalid("push peer id"));
                }
                Self::Push(PushRequest::decode(body)?)
            }
        })
    }

    /// Decodes a frame and checks its body.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        Self::from_frame(&Frame::decode(bytes)?)
    }
}

/// The credit each receiver grants when a peer opens. A sender has none before it and may never
/// send more than it was granted, so the relay closes a peer that does.
pub const CREDIT_WINDOW: u32 = 64 * 1024;

fn check_credit(bytes: u32) -> Result<(), DecodeError> {
    if bytes == 0 || bytes > MAX_CREDIT_GRANT {
        return Err(DecodeError::Invalid("credit grant"));
    }
    Ok(())
}
