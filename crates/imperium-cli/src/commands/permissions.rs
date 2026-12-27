//! `imperium permissions`: convert saved permission rules, and trust repositories' allow rules.

use clap::Subcommand;

use crate::permissions;

#[derive(Debug, Subcommand)]
pub(crate) enum PermissionsCommand {
    /// Show how your saved permission rules convert to Claude Code's allow, ask and deny lists,
    /// which allow rules are held for review, what each repository's files add, and every change
    /// to what runs unasked. Reads your configuration and writes nothing.
    Migrate {
        /// Print the report without writing anything.
        #[arg(long)]
        dry_run: bool,
    },
    #[command(hide = true)]
    /// Show a repository's allow rules and, once you agree, let them decide.
    Trust {
        /// The repository's folder (default: the current one).
        folder: Option<String>,
    },
    #[command(hide = true)]
    /// Stop trusting a repository's allow rules.
    Revoke {
        /// The repository's folder (default: the current one).
        folder: Option<String>,
    },
    #[command(hide = true)]
    /// List the repositories you trust.
    List,
}

/// Runs one `imperium permissions` subcommand.
pub(crate) fn run(command: PermissionsCommand) -> anyhow::Result<()> {
    match command {
        PermissionsCommand::Migrate { dry_run } => permissions::migrate(dry_run),
        PermissionsCommand::Trust { folder } => permissions::trust(folder),
        PermissionsCommand::Revoke { folder } => permissions::revoke(folder),
        PermissionsCommand::List => permissions::list(),
    }
}
