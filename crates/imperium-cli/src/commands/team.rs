//! `imperium team`: the settings a team shares through a Git repository.

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub(crate) enum TeamCommand {
    /// Join the team whose repository is at a URL.
    Join { url: String },
    /// Accept the team's pending changes.
    Accept,
    /// Leave the team.
    Leave,
    /// Bind one of the team's environment templates to folders on this computer.
    Bind {
        template: String,
        /// A folder of the template and where it is here; repeat for each.
        #[arg(long = "folder", value_name = "NAME=PATH")]
        folders: Vec<String>,
    },
    /// Publish your changes to the team.
    Push {
        #[arg(short, long)]
        message: String,
        /// Show what would be published without publishing it.
        #[arg(long)]
        dry_run: bool,
    },
    /// Fetch the team's changes.
    Pull,
    /// Show the team, its rules and notices.
    Status {
        #[arg(long)]
        json: bool,
    },
}

/// Runs one `imperium team` subcommand.
pub(crate) fn run(_command: TeamCommand) -> anyhow::Result<()> {
    super::not_available("team")
}
