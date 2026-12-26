//! `imperium update`: update Imperium from the command line.

use clap::{Args, ValueEnum};

/// The release channel of `imperium update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum Channel {
    Stable,
    Experimental,
}

#[derive(Debug, Args)]
pub(crate) struct UpdateArgs {
    /// Only print the installed and latest versions; change nothing.
    #[arg(long)]
    pub(crate) check: bool,
    /// Release channel; defaults to the `update.channel` setting.
    #[arg(long, value_enum)]
    pub(crate) channel: Option<Channel>,
    /// Go back to the version installed before the last update.
    #[arg(long, conflicts_with_all = ["check", "channel"])]
    pub(crate) rollback: bool,
}

/// Runs `imperium update`.
pub(crate) fn run(_args: UpdateArgs) -> anyhow::Result<()> {
    super::not_available("update")
}
