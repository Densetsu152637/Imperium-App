//! `imperium env` and `imperium env agent`: environments and the named agents in them.

use clap::Subcommand;

use std::path::PathBuf;

use crate::{env, initiative};

#[derive(Debug, Subcommand)]
pub(crate) enum AgentCommand {
    /// List the environment's persistent agents.
    List {
        /// Environment name or id.
        env: String,
    },
    /// Add a persistent agent; it starts at once.
    Add {
        /// Environment name or id.
        env: String,
        /// The agent's name, unique in the environment.
        name: String,
        /// What the agent is for, added to its instructions.
        #[arg(long)]
        role: Option<String>,
        /// How much initiative it takes: off (the default), suggest, or act.
        #[arg(long, value_parser = ["off", "suggest", "act"])]
        initiative: Option<String>,
        /// Model the agent uses.
        #[arg(long)]
        model: Option<String>,
        /// Permission mode of the agent's sessions.
        #[arg(long, value_parser = ["ask", "default", "auto", "accept_edits", "plan", "dont_ask", "full"])]
        mode: Option<String>,
        /// Reasoning effort of the agent's sessions.
        #[arg(long)]
        effort: Option<String>,
        #[command(flatten)]
        profile: env::ProfileArgs,
    },
    /// Rename an agent or change its role or permission profile.
    Set {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long, value_parser = ["off", "suggest", "act"])]
        initiative: Option<String>,
        /// Model the agent uses.
        #[arg(long)]
        model: Option<String>,
        /// Permission mode of the agent's sessions.
        #[arg(long, value_parser = ["ask", "default", "auto", "accept_edits", "plan", "dont_ask", "full"])]
        mode: Option<String>,
        /// Reasoning effort of the agent's sessions.
        #[arg(long)]
        effort: Option<String>,
        #[command(flatten)]
        profile: env::ProfileArgs,
    },
    /// Delete an agent (its session is archived).
    Rm {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
        /// Delete it without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Show where an agent's initiative stands.
    Initiative {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
    },
    /// List the agent's suggested work and its latest reminder of what is left.
    Suggestions {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
    },
    /// Start one of the agent's suggestions as a session.
    Start {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
        /// The suggestion's id.
        suggestion: String,
    },
    /// Dismiss one of the agent's suggestions.
    Dismiss {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
        /// The suggestion's id.
        suggestion: String,
    },
    /// Ask the agent to review its environment now (it needs initiative turned on).
    Review {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
    },
    /// Send an agent a message.
    Send {
        env: String,
        agent: String,
        text: String,
    },
    /// Show where an agent stands; exits 1 when it is blocked or not running.
    Status { env: String, agent: String },
    /// Stop an agent taking new work.
    Pause { env: String, agent: String },
    /// Let a paused agent work again.
    Resume { env: String, agent: String },
    /// Restart an agent.
    Restart { env: String, agent: String },
    /// Bring back a deleted agent; without a name, list the deleted ones.
    Restore { env: String, agent: Option<String> },
    /// Go on with work of an agent that restarts interrupted.
    Continue {
        env: String,
        agent: String,
        /// The waiting item's id.
        item: String,
    },
    /// Drop work of an agent that restarts interrupted.
    Discard {
        env: String,
        agent: String,
        item: String,
    },
    /// Start the agent on a fresh conversation.
    Fresh { env: String, agent: String },
    /// An agent's notes.
    Notes {
        #[command(subcommand)]
        command: AgentNotesCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum AgentNotesCommand {
    /// Show the notes.
    Show { env: String, agent: String },
    /// Add a note, or change the one given by `--entry`.
    Edit {
        env: String,
        agent: String,
        /// The note; read from `--file` or standard input when not given.
        text: Option<String>,
        /// Read the note from this file.
        #[arg(long, conflicts_with = "text")]
        file: Option<PathBuf>,
        #[arg(long, value_name = "ID")]
        entry: Option<String>,
    },
    /// Delete all of an agent's notes.
    Clear { env: String, agent: String },
}

#[derive(Debug, Subcommand)]
pub(crate) enum EnvCommand {
    /// List environments and their folders.
    List,
    /// Create an environment, optionally with folders (the first is the working directory).
    Create { name: String, folders: Vec<PathBuf> },
    /// Add a folder to an environment.
    AddFolder {
        /// Environment name or id.
        env: String,
        folder: PathBuf,
    },
    /// Remove a folder from an environment (the folder itself is untouched).
    RemoveFolder {
        /// Environment name or id.
        env: String,
        folder: PathBuf,
    },
    /// Rename an environment.
    Rename {
        /// Environment name or id.
        env: String,
        name: String,
    },
    /// Delete an environment (its folders are untouched).
    Delete {
        /// Environment name or id.
        env: String,
    },
    /// Choose where an environment's tools run: local, docker, wsl, or ssh. For a remote
    /// runtime, its folders are paths inside it.
    SetRuntime {
        /// Environment name or id.
        env: String,
        /// `local`, `docker`, `wsl`, or `ssh`.
        kind: String,
        /// docker: the image (each command runs in a fresh container with the folders mounted).
        #[arg(long)]
        image: Option<String>,
        /// docker: a running container to `docker exec` into instead.
        #[arg(long)]
        container: Option<String>,
        /// wsl: the distribution.
        #[arg(long)]
        distro: Option<String>,
        /// ssh: a host alias from your SSH config, or user@host[:port].
        #[arg(long)]
        host: Option<String>,
    },
    /// Check that an environment's runtime can be reached.
    Test {
        /// Environment name or id.
        env: String,
    },
    /// Show or set how sessions you start in an environment begin: chat or code, the profile,
    /// and code mode. Without a flag, shows them.
    Sessions {
        /// Environment name or id.
        env: String,
        /// `chat`, `code`, or `follow` (follow Settings).
        #[arg(long)]
        mode: Option<String>,
        /// A profile, such as `consul` or `native`, or `follow`.
        #[arg(long)]
        profile: Option<String>,
        /// `on`, `off`, `auto` (local models only), or `follow`.
        #[arg(long)]
        code_mode: Option<String>,
    },
    /// Show what the environment's own `.imperium/config.toml` changes for its sessions, and
    /// what it asked for that was refused (it can only narrow your settings).
    Config {
        /// Environment name or id.
        env: String,
    },
    /// Manage an environment's persistent agents (none exist until added).
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
}

/// Runs one `imperium env` subcommand.
pub(crate) fn run(command: EnvCommand) -> anyhow::Result<()> {
    match command {
        EnvCommand::List => env::list(),
        EnvCommand::Create { name, folders } => env::create(name, folders),
        EnvCommand::AddFolder { env: id, folder } => env::add_folder(id, folder),
        EnvCommand::RemoveFolder { env: id, folder } => env::remove_folder(id, folder),
        EnvCommand::Rename { env: id, name } => env::rename(id, name),
        EnvCommand::Delete { env: id } => env::delete(id),
        EnvCommand::SetRuntime {
            env: id,
            kind,
            image,
            container,
            distro,
            host,
        } => env::set_runtime(id, env::runtime(&kind, image, container, distro, host)?),
        EnvCommand::Test { env: id } => env::test(id),
        EnvCommand::Sessions {
            env: id,
            mode,
            profile,
            code_mode,
        } => env::sessions(
            id,
            env::SessionFlags {
                mode,
                profile,
                code_mode,
            },
        ),
        EnvCommand::Config { env: id } => env::config(id),
        EnvCommand::Agent { command } => agent(command),
    }
}

/// Runs one `imperium env agent` subcommand.
fn agent(command: AgentCommand) -> anyhow::Result<()> {
    match command {
        AgentCommand::List { env: id } => env::agent_list(id),
        AgentCommand::Add {
            env: id,
            name,
            role,
            initiative,
            model,
            mode,
            effort,
            profile,
        } => {
            let overrides = env::Overrides {
                model,
                mode,
                effort,
            };
            env::agent_add(id, name, role, initiative, overrides, profile)
        }
        AgentCommand::Set {
            env: id,
            agent,
            name,
            role,
            initiative,
            model,
            mode,
            effort,
            profile,
        } => {
            let overrides = env::Overrides {
                model,
                mode,
                effort,
            };
            env::agent_set(id, agent, name, role, initiative, overrides, profile)
        }
        AgentCommand::Rm {
            env: id,
            agent,
            yes,
        } => env::agent_remove(id, agent, yes),
        AgentCommand::Continue {
            env: id,
            agent,
            item,
        } => env::agent_item(id, agent, item, false),
        AgentCommand::Discard {
            env: id,
            agent,
            item,
        } => env::agent_item(id, agent, item, true),
        AgentCommand::Initiative { env: id, agent } => initiative::show(id, agent),
        AgentCommand::Suggestions { env: id, agent } => initiative::suggestions(id, agent),
        AgentCommand::Start {
            env: id,
            agent,
            suggestion,
        } => initiative::start(id, agent, suggestion),
        AgentCommand::Dismiss {
            env: id,
            agent,
            suggestion,
        } => initiative::dismiss(id, agent, suggestion),
        AgentCommand::Review { env: id, agent } => initiative::review(id, agent),
        AgentCommand::Send {
            env: id,
            agent,
            text,
        } => env::agents::send(id, agent, text),
        AgentCommand::Status { env: id, agent } => env::agents::status(id, agent),
        AgentCommand::Pause { env: id, agent } => env::agents::pause(id, agent),
        AgentCommand::Resume { env: id, agent } => env::agents::resume(id, agent),
        AgentCommand::Restart { env: id, agent } => env::agents::restart(id, agent),
        AgentCommand::Restore { env: id, agent } => env::agents::restore(id, agent),
        AgentCommand::Fresh { env: id, agent } => env::agents::fresh(id, agent),
        AgentCommand::Notes { command } => match command {
            AgentNotesCommand::Show { env: id, agent } => env::agents::notes_show(id, agent),
            AgentNotesCommand::Edit {
                env: id,
                agent,
                text,
                file,
                entry,
            } => env::agents::notes_edit(id, agent, text, file, entry),
            AgentNotesCommand::Clear { env: id, agent } => env::agents::notes_clear(id, agent),
        },
    }
}
