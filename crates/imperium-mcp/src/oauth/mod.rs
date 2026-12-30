//! OAuth for remote (HTTP) MCP servers, following the MCP authorization specification.
//!
//! The pieces:
//!
//! - **Discovery.** A server that wants a sign-in answers 401 with a `WWW-Authenticate`
//!   challenge. From it (or from the well-known locations) the client reads the protected
//!   resource metadata (RFC 9728), then the authorization server's metadata (RFC 8414). The
//!   server must advertise PKCE with `S256`, or the sign-in is refused.
//! - **Registration.** Imperium registers itself as a public native client (RFC 7591) at the
//!   authorization server's registration endpoint, or uses the client the user registered there
//!   themselves ([`OwnClient`]), which a server without that endpoint needs.
//! - **Authorization code flow with PKCE.** [`begin`] listens on `127.0.0.1` on a random port,
//!   builds the authorization URL (with `state`, the `S256` code challenge, and the `resource`
//!   indicator of RFC 8707) and returns it; the user opens it in their own browser. Imperium
//!   never drives a browser. [`PendingLogin::finish`] waits for the redirect to the loopback
//!   listener, refuses a response whose `state` differs, and exchanges the code for tokens.
//! - **Storage.** Tokens and the client registration go to a [`CredentialStore`] (the OS
//!   keychain in the daemon), keyed by server name, and are bound to the server's URL: tokens
//!   issued for one resource are never offered to any other.
//! - **Use.** [`OAuthSource`] is the [`TokenSource`] an HTTP client asks before each request. It
//!   refreshes an expiring token (keeping a rotated refresh token), and signs the server out when
//!   the authorization server rejects the refresh token for good.
//! - **Sign-out.** [`logout`] revokes the token where the server offers revocation, then forgets
//!   everything stored.
//!
//! Nothing here starts on its own: a session that finds a server unsigned reports that it needs
//! sign-in and goes on. Only [`begin`], called for a user's explicit request, starts a flow.
//! Tokens never appear in errors or logs.

use std::time::Duration;

#[cfg(test)]
use discovery::path_covers;
pub(crate) use discovery::shown_scope;
pub use discovery::{Challenge, parse_challenge};
#[cfg(test)]
use login::{Callback, check_callback, without_secret};
pub use login::{LoginOptions, OwnClient, PendingLogin, begin, begin_with};
pub use source::{OAuthSource, Revocation, forget_for_removal, logout};
#[cfg(test)]
use store::expiry;
pub use store::{
    CredentialStore, all_credential_keys, credential_keys, forget, forget_all, is_signed_in,
};
#[cfg(test)]
use token::{code_challenge, random_token, same_secret};
#[cfg(test)]
use url::{canonical, form_body, secure_url, well_known};

mod discovery;
mod login;
mod source;
mod store;
#[cfg(test)]
mod tests;
mod token;
mod url;

/// How long a sign-in may wait for the user to finish in their browser.
pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_BODY: usize = 1 << 20;
/// A token expiring within this many seconds is refreshed before use.
const REFRESH_SKEW_SECS: u64 = 60;
/// No access token is trusted to live longer than this, whatever `expires_in` says.
const MAX_LIFETIME_SECS: u64 = 365 * 24 * 3600;
const CALLBACK_PATH: &str = "/callback";
const CLIENT_NAME: &str = "Imperium";

/// Why a sign-in step failed. Never carries a token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct OAuthError(pub String);

fn fail<T>(message: impl Into<String>) -> Result<T, OAuthError> {
    Err(OAuthError(message.into()))
}

// ---- credential storage ----
