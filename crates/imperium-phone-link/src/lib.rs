//! The phone's link to a computer's daemon.
//!
//! The crate holds everything about reaching a daemon that does not depend on a particular
//! network path: the [`Transport`] trait, two TLS transports ([`PinnedTls`], which trusts one
//! public key, and [`SystemTls`], which trusts the platform's roots), device credentials, the
//! `system.handshake` exchange with protocol-skew handling, reconnection with capped backoff,
//! and pairing: [`PairingUri`] (what a computer shows) and [`PinnedTls::pair`] (the one-time
//! code exchanged for a device token over the pinned connection). [`PairUri`] is the form shown
//! as a QR code, which also says whether the phone pins the key or uses system trust. The crate
//! has no UI or Tauri
//! dependency, so later transports (an encrypted-channel transport, a relay client) implement
//! [`Transport`] in their own crates and the app's connection logic does not change. [`fake`] is an in-memory transport for tests.
//!
//! Both TLS transports speak TLS 1.3 only. Nothing that identifies the device (the token) is
//! written until the TLS handshake, including the server's proof that it holds the key it
//! presented, has succeeded.
//!
//! # Android
//!
//! [`SystemTls`] verifies through `rustls-platform-verifier`, which on Android calls into the
//! JVM. The app must include that crate's Kotlin component in its Android build and initialise
//! it once, with the application context, before the first [`SystemTls`] connect (for example
//! `rustls_platform_verifier::android::init_with_env`). Until it is initialised, the platform
//! verifier panics when it is asked to verify a certificate. [`PinnedTls`] does not use the
//! platform verifier and needs no initialisation.

#![warn(unreachable_pub)]

mod connection;
mod credential;
mod error;
pub mod fake;
mod noise;
mod pair_uri;
mod pairing;
mod reconnect;
mod spki;
mod tls;
mod transport;

pub use connection::Connection;
pub use credential::{Credential, CredentialError, MemoryCredential, Token};
pub use error::LinkError;
pub use noise::NoiseTransport;
pub use pair_uri::{
    NoiseOffer, PairAddress, PairTransport, PairTrust, PairUri, PairUriError, RelayOffer, hex_key,
};
pub use pairing::{PAIRING_URI_PREFIX, PairingUri, PairingUriError};
pub use reconnect::{Backoff, connect_with_retry, random_unit};
pub use spki::spki_of_certificate;
pub use tls::{Paired, PinError, PinnedTls, SpkiPin, SystemTls, is_tailnet_host};
pub use transport::{Duplex, Transport};
