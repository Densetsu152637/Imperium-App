//! `imperium signing`: the signers you have named.

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub(crate) enum SigningCommand {
    /// Name a signer's fingerprint; an empty name removes it.
    Pin { fingerprint: String, name: String },
    /// List the named signers.
    Pins,
}

/// Runs one `imperium signing` subcommand.
pub(crate) fn run(_command: SigningCommand) -> anyhow::Result<()> {
    super::not_available("signing")
}
