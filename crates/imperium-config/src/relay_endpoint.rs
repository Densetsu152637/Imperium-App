//! The one relay the daemon registers with for remote access. No setting or environment variable
//! changes it.

/// The relay's host. No domain exists yet, so it is a reserved name that resolves nowhere and
/// `remote.enable` says so.
pub const DEFAULT_RELAY_HOST: &str = "relay.imperium-cloud.invalid";
