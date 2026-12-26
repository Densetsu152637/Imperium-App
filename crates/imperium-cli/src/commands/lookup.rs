//! `imperium lookup`: the offline lookup packs on the daemon's computer.

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub(crate) enum LookupCommand {
    /// Show the lookup packs and which are installed.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Download and install packs.
    Install {
        #[arg(required = true)]
        packs: Vec<String>,
        /// A licence you accept, by its name; repeat for each.
        #[arg(long = "accept-licence", value_name = "LICENCE")]
        accept_licences: Vec<String>,
    },
    /// Remove installed packs.
    Remove {
        #[arg(required = true)]
        packs: Vec<String>,
    },
}

/// Runs one `imperium lookup` subcommand.
pub(crate) fn run(_command: LookupCommand) -> anyhow::Result<()> {
    super::not_available("lookup")
}
