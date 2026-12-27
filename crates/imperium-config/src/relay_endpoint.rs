//! The one relay the daemon registers with for remote access. No setting or environment variable
//! changes it.

/// The relay's host, and the host a paired phone signs in to. No domain exists yet, so both are
/// reserved names that resolve nowhere and `remote.enable` says so. Named in
/// `imperium_api::cloud_host`.
pub use imperium_api::cloud_host::{API_HOST as CLOUD_HOST, RELAY_HOST as DEFAULT_RELAY_HOST};
