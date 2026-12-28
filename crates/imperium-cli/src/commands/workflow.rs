//! `imperium workflow`: workflow packs and context retrieval.

use clap::Subcommand;

use std::path::PathBuf;

use crate::workflow;
use crate::workflow_cli;

#[derive(Debug, Subcommand)]
pub(crate) enum WorkflowCommand {
    /// Show the load manifest an agent in a role would get for a task.
    Resolve {
        /// The task or message.
        task: String,
        /// root, manager, leaf, or a role the pack's manifest defines.
        #[arg(long, default_value = "root")]
        role: String,
        /// Project folder; defaults to the current directory.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Workflow folders to use instead of workflow.packs.
        #[arg(long = "pack")]
        packs: Vec<PathBuf>,
    },
    /// List the workflows that can be run.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Run a workflow.
    Run {
        /// A workflow name or package path.
        workflow: String,
        /// An argument as `key=value`; repeat for several.
        #[arg(long = "arg", value_name = "KEY=VALUE")]
        args: Vec<String>,
        #[arg(long)]
        env: Option<String>,
        /// Most tokens the run may use.
        #[arg(long, value_name = "TOKENS")]
        budget: Option<u64>,
        /// Most time the run may take, such as `30m` or `2h`.
        #[arg(long, value_name = "DURATION")]
        wall: Option<String>,
        /// Most agents the run may start.
        #[arg(long, value_name = "N")]
        max_agents: Option<u32>,
        /// Start it and leave.
        #[arg(long)]
        detach: bool,
        /// Allow the hosted `strong` model for this run.
        #[arg(long)]
        hosted_strong: bool,
        /// Let the run read only.
        #[arg(long)]
        read_only: bool,
    },
    /// Show a workflow run.
    Status {
        run_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Continue a stopped run.
    Resume { run_id: String },
    /// Stop a run.
    Stop { run_id: String },
    /// Approve a package's hash so it can run.
    Approve {
        workflow: String,
        /// The hash shown by `list`.
        #[arg(long)]
        hash: Option<String>,
    },
}

/// Runs one `imperium workflow` subcommand.
pub(crate) fn run(command: WorkflowCommand) -> anyhow::Result<()> {
    match command {
        WorkflowCommand::Resolve {
            task,
            role,
            project,
            packs,
        } => workflow::resolve(&role, &task, project, packs),
        WorkflowCommand::List { json } => workflow_cli::list(json),
        WorkflowCommand::Run {
            workflow,
            args,
            env,
            budget,
            wall,
            max_agents,
            detach,
            hosted_strong,
            read_only,
        } => workflow_cli::start(workflow_cli::Start {
            workflow,
            args,
            env,
            budget,
            wall,
            max_agents,
            detach,
            hosted_strong,
            read_only,
        }),
        WorkflowCommand::Status { run_id, json } => workflow_cli::status(run_id, json),
        WorkflowCommand::Resume { run_id } => workflow_cli::resume(run_id),
        WorkflowCommand::Stop { run_id } => workflow_cli::stop(run_id),
        WorkflowCommand::Approve {
            workflow: name,
            hash,
        } => workflow::approve(&name, hash.as_deref()),
    }
}
