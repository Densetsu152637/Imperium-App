//! The phone's way to a computer through the hosted relay. [`RelayTransport`] implements
//! `imperium-phone-link`'s [`Transport`], so the connection logic (handshake, resume, reconnect)
//! is the same as on the local network; [`LanFirst`] tries the local network first.
//!
//! The relay is not trusted: the Noise session runs end to end, a refusal carries no reason, and
//! nothing the relay says can unpair the phone (every relay failure can be retried).

#![warn(unreachable_pub)]

/// What a phone's notification code opens a push title with.
pub use imperium_config::{PushTitle, open_push};

mod push;
mod relay;
pub mod signin;
mod ticket;
mod tls;

pub use imperium_remote_proto::control::PushPlatform;
pub use push::{NoPushToken, OpenedTitle, Push, PushToken, PushTransport, forget_push};
pub use relay::{RelayPaired, RelayRoute, RelayTransport, pair_through_relay, relay_url};
pub use ticket::{LanFirst, decode_hex, encode_hex};

pub use imperium_config::DEFAULT_RELAY_HOST;
pub use imperium_phone_link::Transport;
