//! `imperium cloud`: Imperium Cloud sign-in and usage.

use clap::Subcommand;

use crate::cloud;

#[derive(Debug, Subcommand)]
pub(crate) enum CloudCommand {
    /// Sign this computer in to Imperium Cloud (or create an account), in your browser.
    Login {
        /// Sign in with a code entered in a browser on any device (for a machine without one).
        #[arg(long)]
        device: bool,
        /// Accept the printed disclosure where it cannot be asked on a terminal.
        #[arg(long)]
        accept_disclosure: bool,
    },
    /// Sign this computer out: revoke its key and remove it.
    Logout,
    /// Show whether this computer is signed in, as which account, and security notices.
    Status,
    /// Show what Imperium Cloud charged.
    Usage {
        /// First day, YYYY-MM-DD (UTC).
        #[arg(long)]
        from: Option<String>,
        /// Last day, YYYY-MM-DD (UTC).
        #[arg(long)]
        to: Option<String>,
        /// Group by model, day or key.
        #[arg(long)]
        by: Option<String>,
    },
}

/// Runs one `imperium cloud` subcommand.
pub(crate) fn run(command: CloudCommand) -> anyhow::Result<()> {
    match command {
        CloudCommand::Login {
            device,
            accept_disclosure: false,
        } => cloud::login(device),
        CloudCommand::Login { .. } => super::not_available("cloud login --accept-disclosure"),
        CloudCommand::Logout => cloud::logout(),
        CloudCommand::Status => cloud::status(),
        CloudCommand::Usage { from, to, by } => cloud::usage(from, to, by),
    }
}
