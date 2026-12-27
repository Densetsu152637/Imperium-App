//! `imperium session`: manage sessions and prepare approvals.

use clap::Subcommand;
use imperium_protocol::methods::{HandoverParams, SessionBundleParams};

use std::path::PathBuf;

use crate::{env, session};

#[derive(Debug, Subcommand)]
pub(crate) enum SessionCommand {
    /// Review and approve a one-use permission envelope on the local daemon.
    PrepareEnvelope {
        /// Absolute directory the approved session may use.
        #[arg(long, value_name = "DIR")]
        project_dir: PathBuf,
        /// JSON file containing the permission envelope.
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
    },
    /// List running sessions (with --archived, the archived ones).
    List {
        /// Show archived sessions instead.
        #[arg(long)]
        archived: bool,
    },
    /// Archive a session: it stops, keeps its history, and does not resume after a restart.
    Archive { session_id: String },
    /// Resume an archived session.
    Unarchive { session_id: String },
    /// Export a session's transcript (messages, tool calls, subagents, files), also an
    /// archived session's: Markdown or JSON, to a file or standard output.
    Export {
        session_id: String,
        /// `md` (default) or `json`.
        #[arg(long, value_name = "FORMAT", default_value = "md")]
        format: String,
        /// Leave out each subagent's own log (their tasks and reports stay).
        #[arg(long)]
        no_subagents: bool,
        /// Write to this file instead of standard output.
        #[arg(short = 'o', long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Preview a session's redacted copy to share and, with --yes, make it: one
    /// `.imperium-session` file with secrets, this computer's folders, personal names and saved
    /// memories replaced.
    Bundle {
        session_id: String,
        /// Copy the bundle to this file, also from a remote daemon, instead of leaving it on the
        /// daemon's machine for a day.
        #[arg(short = 'o', long, value_name = "FILE")]
        output: Option<PathBuf>,
        /// Make the bundle; without it only the preview is shown.
        #[arg(long)]
        yes: bool,
        /// Include this binary file, by its name in the preview. Binary files are not redacted.
        #[arg(long, value_name = "NAME")]
        include_binary: Vec<String>,
        /// Keep the saved memories that were added to messages.
        #[arg(long)]
        include_memory: bool,
        /// Keep your name, this computer's name and email addresses.
        #[arg(long)]
        include_personal: bool,
        /// Leave this finding as it is, by its id in the preview (only one that merely looks like
        /// a secret).
        #[arg(long, value_name = "ID")]
        keep: Vec<String>,
        /// Sign the bundle with your key.
        #[arg(long)]
        sign: bool,
        /// Include every checkpoint.
        #[arg(long)]
        include_checkpoints: bool,
        /// Include this checkpoint; repeat for several.
        #[arg(long = "checkpoint", value_name = "N")]
        checkpoints: Vec<u32>,
    },
    /// Store a bundle as a new, archived, read-only session.
    Import {
        file: PathBuf,
        /// Let search find its text.
        #[arg(long)]
        searchable: bool,
    },
    /// Start a new session from an imported one, with the environment's folders, permissions
    /// and model. The imported session stays read-only.
    Fork {
        session_id: String,
        /// Environment to fork into, by name or id.
        #[arg(long)]
        environment: String,
        /// Folder for the checkpoints of the bundle's next repository, once per repository in
        /// order; `-` skips one. It must be the top folder of one of the environment's
        /// repositories. Without it, the fork cannot be rewound to the bundle's checkpoints.
        #[arg(long = "checkpoint-repository", value_name = "PATH")]
        checkpoint_repositories: Vec<String>,
    },
    /// Hand a session over to another computer connected with `imperium remote connect`.
    ContinueOn {
        /// Name of the remote.
        target: String,
        session_id: String,
        /// Environment there to continue in.
        #[arg(long)]
        env: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Send the Git project's files too (needs the `handover.files` setting on both sides).
        #[arg(long, conflicts_with = "no_files")]
        files: bool,
        /// Leave the files behind.
        #[arg(long)]
        no_files: bool,
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Bring a handed-over session back to this computer.
    BringBack { session_id: String },
    /// Show what the files that came back would change in your folder, and apply them.
    ReturnedFiles {
        session_id: String,
        /// Write the merged changes into the folder.
        #[arg(long, conflicts_with = "accept_held")]
        apply: bool,
        /// Also take changes to files that alter how Git behaves (`.gitattributes` and such).
        #[arg(long)]
        accept_held: bool,
    },
    /// Give up the copy left on a computer that is gone for good. Nothing is erased there.
    ForgetCopy { session_id: String },
    /// Delete a bundle that is still on the daemon's machine, by its file name.
    BundleRemove { name: String },
    /// Stop and forget a session so it does not continue after a restart.
    Delete {
        session_id: String,
        /// Also remove the session's git worktrees (their branches are kept).
        #[arg(long)]
        remove_worktrees: bool,
    },
}

/// Runs one `imperium session` subcommand.
pub(crate) fn run(command: SessionCommand) -> anyhow::Result<()> {
    match command {
        SessionCommand::PrepareEnvelope { project_dir, file } => {
            session::prepare_envelope::run(&project_dir, &file)
        }
        SessionCommand::List { archived } => session::list(archived),
        SessionCommand::Archive { session_id } => session::set_archived(session_id, true),
        SessionCommand::Unarchive { session_id } => session::set_archived(session_id, false),
        SessionCommand::Export {
            session_id,
            format,
            no_subagents,
            output,
        } => session::export(session_id, &format, no_subagents, output),
        SessionCommand::Bundle {
            session_id,
            output,
            yes,
            include_binary,
            include_memory,
            include_personal,
            keep,
            sign,
            include_checkpoints,
            checkpoints,
        } => session::bundle::run(
            SessionBundleParams {
                session_id,
                dry_run: false,
                include_memory,
                include_personal,
                include_binary,
                keep,
                sign,
                // Opting a checkpoint in means checkpoints are wanted.
                include_checkpoints: include_checkpoints || !checkpoints.is_empty(),
                checkpoints,
            },
            output,
            yes,
        ),
        SessionCommand::Import { file, searchable } => session::import(&file, searchable),
        SessionCommand::Fork {
            session_id,
            environment,
            checkpoint_repositories,
        } => session::fork(session_id, &environment, &checkpoint_repositories),
        SessionCommand::ContinueOn {
            target,
            session_id,
            env,
            model,
            files,
            no_files,
            yes,
        } => session::handover::continue_on(
            HandoverParams {
                session_id,
                remote: Some(target),
                environment_id: env,
                model,
                token: None,
                files: files && !no_files,
            },
            yes,
        ),
        SessionCommand::BringBack { session_id } => session::handover::bring_back(session_id),
        SessionCommand::ReturnedFiles {
            session_id,
            apply,
            accept_held,
        } => session::handover::returned_files(session_id, apply, accept_held),
        SessionCommand::ForgetCopy { session_id } => session::handover::forget_copy(session_id),
        SessionCommand::BundleRemove { name } => session::bundle::remove(name),
        SessionCommand::Delete {
            session_id,
            remove_worktrees,
        } => env::delete_session(session_id, remove_worktrees),
    }
}
