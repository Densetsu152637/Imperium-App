//! `imperium schedule`: scheduled tasks the daemon runs.

use std::path::PathBuf;

use clap::{Args, Subcommand};

use crate::schedule;

/// What a scheduled task does and when; on `edit`, only what is given changes.
#[derive(Debug, Default, Args)]
pub(crate) struct ScheduleFields {
    #[arg(long)]
    pub(crate) name: Option<String>,
    /// What the run is asked to do.
    #[arg(long)]
    pub(crate) prompt: Option<String>,
    /// A cron expression; repeat for several triggers.
    #[arg(long, value_name = "EXPRESSION")]
    pub(crate) cron: Vec<String>,
    /// An interval such as `6h`.
    #[arg(long, value_name = "INTERVAL")]
    pub(crate) every: Vec<String>,
    /// A time to run once.
    #[arg(long, value_name = "TIME")]
    pub(crate) at: Vec<String>,
    /// Run whenever the daemon starts.
    #[arg(long)]
    pub(crate) on_daemon_start: bool,
    /// Time zone of the cron expressions.
    #[arg(long, value_name = "ZONE")]
    pub(crate) tz: Option<String>,
    #[arg(long)]
    pub(crate) env: Option<String>,
    #[arg(long = "folder", value_name = "PATH")]
    pub(crate) folders: Vec<PathBuf>,
    #[arg(long)]
    pub(crate) profile: Option<String>,
    #[arg(long)]
    pub(crate) model: Option<String>,
    #[arg(long, value_name = "MODE")]
    pub(crate) mode: Option<imperium_protocol::methods::SessionMode>,
    /// Run this workflow instead of a prompt.
    #[arg(long)]
    pub(crate) workflow: Option<String>,
    /// Give the run to this agent of the environment.
    #[arg(long, alias = "to-agent", requires = "env")]
    pub(crate) agent: Option<String>,
    /// A TOML file holding any field of a task; flags override what it says.
    #[arg(long, value_name = "FILE")]
    pub(crate) file: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ScheduleCommand {
    /// List schedules with their next and last runs.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Create a schedule.
    Add(Box<ScheduleFields>),
    /// Change a schedule.
    Edit {
        id: String,
        #[command(flatten)]
        fields: Box<ScheduleFields>,
    },
    /// Show one schedule.
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Turn a schedule on.
    Enable { id: String },
    /// Turn a schedule off.
    Disable { id: String },
    /// Delete a schedule.
    Delete { id: String },
    /// Run a schedule now.
    Run { id: String },
    /// List the runs of a schedule.
    Runs {
        id: String,
        #[arg(long)]
        json: bool,
        /// Show the calls that ran without your answer in its `auto` runs.
        #[arg(long)]
        calls: bool,
    },
    /// Stop a running scheduled task.
    Stop { id: String },
    /// Pause every schedule.
    PauseAll,
    /// Resume the schedules after `pause-all`.
    Resume,
    /// Approve a schedule so it may start.
    Approve { id: String },
}

/// Runs one `imperium schedule` subcommand.
pub(crate) fn run(command: ScheduleCommand) -> anyhow::Result<()> {
    match command {
        ScheduleCommand::List { json } => schedule::list(json),
        ScheduleCommand::Add(fields) => schedule::add(*fields),
        ScheduleCommand::Edit { id, fields } => schedule::edit(id, *fields),
        ScheduleCommand::Show { id, json } => schedule::show(&id, json),
        ScheduleCommand::Enable { id } => schedule::enable(id, true),
        ScheduleCommand::Disable { id } => schedule::enable(id, false),
        ScheduleCommand::Delete { id } => schedule::delete(id),
        ScheduleCommand::Run { id } => schedule::run(id),
        ScheduleCommand::Runs {
            id,
            json,
            calls: true,
        } => schedule::calls(&id, json),
        ScheduleCommand::Runs { id, json, .. } => schedule::runs(id, json),
        ScheduleCommand::Stop { id } => schedule::stop(id),
        ScheduleCommand::PauseAll => schedule::kill_switch(true),
        ScheduleCommand::Resume => schedule::kill_switch(false),
        ScheduleCommand::Approve { id } => schedule::approve(id),
    }
}
