//! The `imperium` command-line client. This file only starts the process and picks the
//! module that runs the command: see `cli.rs` for the command line, `commands/` for what
//! each group does and `rpc.rs` for the daemon connection.

mod agents;
mod api;
mod approvals;
mod autostart;
mod bench;
mod caller_record;
mod changes;
mod chat;
mod cli;
#[cfg(test)]
mod cli_tests;
mod cloud;
mod commands;
mod cursus;
mod env;
mod harness;
mod initiative;
mod lifetime;
mod limits;
mod local;
mod mcp_login;
mod memory;
mod model_check;
mod mods;
mod pack;
mod permissions;
mod phone;
mod plugins;
#[cfg(feature = "pool")]
mod pool;
mod project;
mod pull;
mod remote;
mod resources;
mod rpc;
mod sandbox;
mod schedule;
mod search;
mod server;
mod session;
mod settings;
mod thinking;
mod vllm;
mod whisper;
mod workflow;
mod workflow_cli;
mod workspaces;

use std::process::ExitCode;

use clap::Parser;

use cli::{Cli, Command};
fn main() -> ExitCode {
    // The unit launcher a sandboxed command's cap unit starts through (`imperium limit ...`).
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|argument| argument == "limit") {
        std::process::exit(imperium_limits::cli::run(
            args.collect(),
            &[std::ffi::OsString::from("limit")],
        ));
    }
    // The hidden child that draws a PDF's pages, started from this program.
    if let Some(code) = imperium_media::pdf_draw::serve_page_drawing() {
        std::process::exit(code);
    }
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let _ = rpc::REMOTE.set(cli.remote);
    match cli.command {
        Command::Ping => commands::direct::ping(),
        Command::Chat {
            env,
            project,
            model,
            context,
            worktree,
            subfolder,
            read_only,
            show_thinking,
            mode,
        } => commands::direct::chat(
            env,
            project,
            model,
            context,
            worktree,
            subfolder,
            read_only,
            show_thinking,
            mode,
        ),
        Command::Session { command } => commands::session::run(command),
        Command::Workspaces { command } => commands::workspaces::run(command),
        Command::Env { command } => commands::env::run(command),
        Command::Config { command } => commands::config::run(command),
        Command::Mods { command } => commands::mods::run(command),
        Command::Plugin { command } => plugins::run(command),
        Command::Secret { command } => commands::secret::run(command),
        Command::Models { command } => commands::models::run(command),
        Command::Runtime { command } => commands::runtime::run(command),
        Command::Search { command } => search::run(command),
        Command::Run(args) => commands::direct::run_eval(args),
        Command::Resources { watch } => resources::show(watch),
        Command::Pet(args) => rpc::block_on(async {
            let (client, _) = rpc::connect().await?;
            imperium_cli::pet::run(client, args).await
        }),
        Command::McpServe {
            tools,
            environment,
            project_dir,
            session,
            model,
            allow_write,
            approval_timeout_s,
            allow_models,
            http,
        } => commands::mcp::serve(
            tools,
            environment,
            project_dir,
            session,
            model,
            allow_write,
            approval_timeout_s,
            allow_models,
            http,
        ),
        Command::Mcp { command } => commands::mcp::run(command),
        Command::Agents { command } => commands::agents::run(command),
        Command::Harness { command } => commands::harness::run(command),
        Command::Api { command } => commands::api::run(command),
        Command::Phone { command } => commands::phone::run(command),
        #[cfg(feature = "pool")]
        Command::Pool { command } => pool::run(command),
        Command::Cloud { command } => commands::cloud::run(command),
        Command::Remote { command } => commands::remote::run(command),
        Command::Server { command } => commands::server::run(command),
        Command::Daemon { command } => commands::daemon::run(command),
        Command::Limits { command } => commands::limits::run(command),
        Command::Permissions { command } => commands::permissions::run(command),
        Command::Hooks { command } => commands::hooks::run(command),
        Command::AutoMode { command } => commands::auto_mode::run(command),
        Command::Sandbox { command } => commands::sandbox::run(command),
        Command::Project { command } => commands::project::run(command),
        Command::Approvals { command } => commands::approvals::run(command),
        Command::Pr { command } => commands::pr::run(command),
        Command::Schedule { command } => commands::schedule::run(command),
        Command::Workflow { command } => commands::workflow::run(command),
        Command::Pack { command } => commands::pack::run(command),
        Command::Memory { command } => commands::memory::run(command),
        Command::Lookup { command } => commands::lookup::run(command),
        Command::Cas { command } => commands::cas::run(command),
        Command::Media { command } => commands::media::run(command),
        Command::Signing { command } => commands::signing::run(command),
        Command::Team { command } => commands::team::run(command),
        Command::Update(args) => commands::update::run(args),
    }
}
