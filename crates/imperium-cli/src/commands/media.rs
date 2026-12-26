//! `imperium media`: the local speech and media sidecar.

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub(crate) enum MediaCommand {
    /// Set up the local media sidecar; asks first.
    Setup {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
}

/// Runs one `imperium media` subcommand.
pub(crate) fn run(_command: MediaCommand) -> anyhow::Result<()> {
    super::not_available("media")
}
