//! `imperium memory`: the global memories.

use clap::Subcommand;

use crate::memory;
use crate::rpc::block_on;

#[derive(Debug, Subcommand)]
pub(crate) enum MemoryCommand {
    /// List your global memories.
    List,
    /// Find memories relevant to a query.
    Search { query: String },
    /// Show one memory.
    Show {
        name: String,
        /// Show the entry as it was at this revision.
        #[arg(long, value_name = "REV")]
        at: Option<String>,
    },
    /// Show the history of an entry.
    History {
        name: String,
        /// Environment whose memory it is; global without it.
        #[arg(long)]
        env: Option<String>,
        /// Delete the entry's history.
        #[arg(long)]
        purge: bool,
    },
    /// Restore an entry to an earlier revision.
    Restore {
        name: String,
        rev: String,
        #[arg(long)]
        env: Option<String>,
    },
    /// Consolidate your memories now.
    Consolidate,
    /// Changes a branch has waiting over your memories.
    Overlay {
        #[command(subcommand)]
        command: OverlayCommand,
    },
    /// Delete a memory.
    Forget {
        name: String,
        /// Only global is listed here; environment memory is the environment's Memory.md file.
        #[arg(long)]
        scope: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum OverlayCommand {
    /// List the waiting changes of a branch.
    List {
        /// The branched session.
        session: String,
    },
    /// Apply one change, or every one, to your memory.
    Apply { session: String, id: Option<String> },
    /// Discard one change, or every one.
    Drop { session: String, id: Option<String> },
}

/// Runs one `imperium memory` subcommand.
pub(crate) fn run(command: MemoryCommand) -> anyhow::Result<()> {
    match command {
        MemoryCommand::List => memory::list(),
        MemoryCommand::Search { query } => memory::search(&query),
        MemoryCommand::Show { name, at: None } => memory::show(&name),
        MemoryCommand::Show {
            name,
            at: Some(rev),
        } => block_on(memory::show_at(name, rev)),
        MemoryCommand::History { name, env, purge } => block_on(memory::history(name, env, purge)),
        MemoryCommand::Restore { name, rev, env } => block_on(memory::restore(name, rev, env)),
        MemoryCommand::Consolidate => block_on(memory::consolidate()),
        MemoryCommand::Overlay { command } => match command {
            OverlayCommand::List { session } => block_on(memory::overlay_list(session)),
            OverlayCommand::Apply { session, id } => block_on(memory::overlay_apply(session, id)),
            OverlayCommand::Drop { session, id } => block_on(memory::overlay_drop(session, id)),
        },
        MemoryCommand::Forget { name, scope } => block_on(memory::forget(name, scope)),
    }
}
