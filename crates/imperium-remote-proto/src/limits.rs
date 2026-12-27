//! Size and time limits shared by both ends and the relay.

/// Largest frame body: the `len` field is a `u16`.
pub const MAX_FRAME_BODY: usize = u16::MAX as usize;

/// Frame header: kind (1), peer id (4), body length (2).
pub const FRAME_HEADER_LEN: usize = 7;

/// Largest encoded frame.
pub const MAX_FRAME_LEN: usize = FRAME_HEADER_LEN + MAX_FRAME_BODY;

/// Largest link message of any kind (a frame or a control message). A relay or client refuses a
/// longer WebSocket message before decoding it.
pub const MAX_LINK_MESSAGE: usize = MAX_FRAME_LEN;

/// Largest Noise message, handshake or transport (the Noise specification's limit).
pub const MAX_NOISE_MESSAGE: usize = 65_535;

/// Noise's authentication tag on every transport message.
pub const NOISE_TAG_LEN: usize = 16;

/// Largest piece of an application message in one transport message: the Noise limit, less the
/// tag and the one-byte continuation flag.
pub const MAX_CHUNK_PAYLOAD: usize = MAX_NOISE_MESSAGE - NOISE_TAG_LEN - 1;

/// Largest reassembled application message. A peer that sends more is closed, so it cannot make
/// the other end buffer without bound.
pub const MAX_REASSEMBLED: usize = 4 * 1024 * 1024;

/// The most a channel's cap can be raised to: what a daemon may send a phone, and the phone
/// receive, over a direct connection. Every cap starts at [`MAX_REASSEMBLED`].
pub const MAX_LARGE_REASSEMBLED: usize = 16 * 1024 * 1024;

/// Largest relay host name in a signed registration or connect message.
pub const MAX_RELAY_HOST: usize = 253;

/// Largest sealed push title.
pub const MAX_PUSH_SEALED: usize = 256;

/// Largest credit grant in one `credit` frame (the proposed window is 64 KiB).
pub const MAX_CREDIT_GRANT: u32 = 1024 * 1024;

/// The longest a pairing ticket may live, as the relay checks it: a pairing ticket whose
/// `not_after` is more than this past the relay's clock is refused. No clock skew is added
/// (remote-relay plan 3.2 grants skew only to bound tickets).
pub const PAIRING_TICKET_LIFETIME_SECS: u64 = 5 * 60;

/// The lifetime [`crate::ticket::Ticket::pairing`] gives a ticket: the 5-minute cap less a
/// 60-second margin, so a relay whose clock is up to a minute behind the daemon's still accepts it.
pub const PAIRING_TICKET_ISSUE_SECS: u64 = PAIRING_TICKET_LIFETIME_SECS - 60;

/// How long a bound ticket may live.
pub const BOUND_TICKET_LIFETIME_SECS: u64 = 30 * 24 * 60 * 60;

/// Clock skew allowed on top of a bound ticket's lifetime: a bound ticket whose `not_after` is
/// further away than its lifetime plus this is refused, so a buggy or forged long-lived ticket cannot outlast
/// a revocation.
pub const CLOCK_SKEW_SECS: u64 = 5 * 60;

/// Time allowed for a Noise handshake to complete.
pub const HANDSHAKE_TIMEOUT_SECS: u64 = 10;

/// A link idle this long without a keepalive is closed.
pub const IDLE_TIMEOUT_SECS: u64 = 120;
