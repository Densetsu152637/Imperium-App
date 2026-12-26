//! `imperium cas`: the Python environment of the exact calculator.

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub(crate) enum CasCommand {
    /// Show whether the calculator's environment is set up.
    Status,
    /// Set up the calculator's environment; asks first and shows the size, source and folder.
    Setup {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Remove the environment and the approval to set it up.
    Remove {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
}

/// Runs one `imperium cas` subcommand.
pub(crate) fn run(_command: CasCommand) -> anyhow::Result<()> {
    super::not_available("cas")
}
