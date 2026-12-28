//! Wire types of the Imperium Cloud gateway that the public app and its fake gateway use.
//!
//! This crate depends on no other Imperium crate. It is the public half of the cloud API: the
//! full contract crate (`imperium-cloud-api`, with the async contract-test suite the real service
//! is held to) lives in the private Imperium-Cloud repository (C1-MOVE), and the two keep the
//! same wire format. The app's HTTP clients are in `imperium-models` (chat) and
//! `imperium-core::cloud` (account, catalogue, sign-in); this crate holds no service internals (no routing, ledger or provider adapters), only the
//! public protocol rules such as OAuth form parsing, loopback-redirect checks and error status codes. It
//! holds:
//!
//! - [`key`]: the `imk_live_` / `imk_test_` key format with its checksum, and a key type that
//!   never prints the secret;
//! - [`currency`]: AUD and USD and the one formatting rule (`A$`, `US$`, never a bare `$`);
//! - [`policy`]: the `Imperium-Request-Id` and `Imperium-Data-Policy` headers and the data policy
//!   order `zdr` > `no_training` > `standard`;
//! - [`chat`] and [`sse`]: Chat Completions requests, responses and streamed chunks, with the
//!   final usage chunk carrying `cost_micro` and `currency`;
//! - [`error`]: the error body and codes;
//! - [`catalogue`] and [`account`]: `/v1/models` and the account routes;
//! - [`oauth`]: the authorization-code (PKCE) and device flows;
//! - [`scenario`]: the `Imperium-Test-Scenario` convention test keys use.

#![warn(unreachable_pub)]

pub mod account;
pub mod catalogue;
pub mod chat;
pub mod currency;
pub mod error;
pub mod key;
pub mod oauth;
pub mod policy;
pub mod scenario;
pub mod sse;

/// The service origin for a base URL: a trailing `/` and a trailing `/v1` are dropped, because
/// the OAuth routes sit outside `/v1`.
pub fn origin(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    base.strip_suffix("/v1").unwrap_or(base).to_string()
}

/// Paths of the gateway's routes. The base URL is the service origin (no `/v1` suffix).
pub mod routes {
    /// `POST`: chat completions (streaming and not).
    pub const CHAT_COMPLETIONS: &str = "/v1/chat/completions";
    /// `GET`: the model catalogue.
    pub const MODELS: &str = "/v1/models";
    /// `GET`: the wallet balance.
    pub const BALANCE: &str = "/v1/account/balance";
    /// `GET`: usage, with `from`, `to` and `group_by` query parameters.
    pub const USAGE: &str = "/v1/account/usage";
    /// `GET`: the caps held in the cloud.
    pub const LIMITS: &str = "/v1/account/limits";
    /// `GET`: security notices.
    pub const NOTICES: &str = "/v1/account/notices";
    /// `POST`: revoke the presented key (sign-out).
    pub const REVOKE_SELF: &str = "/v1/keys/self/revoke";
    /// `GET`: the authorization page (system browser, loopback redirect, PKCE).
    pub const OAUTH_AUTHORIZE: &str = "/oauth/authorize";
    /// `POST`: code exchange and device-code polling.
    pub const OAUTH_TOKEN: &str = "/oauth/token";
    /// `POST`: start the device flow.
    pub const OAUTH_DEVICE_CODE: &str = "/oauth/device/code";
    /// `GET`: liveness.
    pub const HEALTHZ: &str = "/healthz";
}
