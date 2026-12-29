//! The Imperium daemon: the single process that owns all state. Clients (the CLI, the desktop
//! app, remote hosts) talk to it over JSON-RPC on a local, token-protected WebSocket.

#![warn(unreachable_pub)]

pub mod admission;
mod app_identity;
mod approvals;
mod attachments;
mod autofix;
mod automerge;
mod bench;
mod browser_control;
mod browser_import;
mod browser_policy;
mod budgets;
mod keep_awake;
pub use budgets::{CallGate, CallUsage};
mod bundle;
mod cas_setup;
mod cas_tool;
mod checkpoints;
mod cloud;
mod coauthors;
pub use cloud::{Cloud, OpenUrl, Redacting, SystemBrowser};
mod agent_files;
mod agent_store;
pub mod code_mode;
mod config;
mod config_changes;
mod connectors;
mod downloads;
mod endpoint;
mod environment_access;
mod environments;
mod eval;
mod events;
mod export;
mod extension_install;
pub mod files;
mod github_token;
mod handoff;
pub mod handover;
pub mod harnesses;
mod house;
mod hub_tags;
mod initiative;
mod knowledge;
mod lang;
mod lifetime;
pub mod limits;
mod llama_runtime;
mod load;
mod local;
mod local_search;
pub mod lookup_packs;
mod lookup_server;
mod marketplaces;
mod mcp;
mod media_schedule;
mod media_sidecar;
mod memory_consolidation;
mod memory_history;
mod merge;
mod mod_install;
mod model_check;
mod model_config;
mod mods;
mod noise_key;
mod onboarding;
mod openai;
pub mod pack_scan;
mod pack_updates;
mod peer;
mod permissions;
mod pets;
mod phone;
mod plugin_install;
mod plugin_records;
mod plugin_suggestions;
#[cfg(feature = "pool")]
pub mod pool;
mod pr_monitor;
mod project_agent;
mod project_trust;
pub mod ratio_state;
mod ratio_tapes;
pub mod remote;
pub mod remote_tls;
mod report_inbox;
mod requests;
pub mod residency;
mod resources;
mod review;
mod rpc;
mod runtime_lock;
mod runtimes;
mod safe_git;
mod scheduler;
mod server;
mod signing;
mod skill_records;
mod state;
mod suggestions;
mod sync;
mod team;
mod team_content;
mod team_push;
mod team_sign;
pub mod terminal;
pub mod tls_listener;
mod token;
mod vllm_setup;
mod voice;
mod voice_consent;
mod voice_fx;
mod voice_profile;
mod voice_speak;
mod watchdog;
mod whisper;
pub mod wire_snapshot;
mod workflow_runs;
mod workflow_trigger;
mod workspaces;
mod worktrees;
mod writers;

pub use approvals::Approvals;

/// Guards a llama.cpp build `runtime.update` installed beside the user's own folders, as the
/// daemon does (for the integration test that runs a real OS-tier command against it).
#[cfg(feature = "testing")]
pub fn guard_beside_build(server: &std::path::Path) {
    llama_runtime::guard_beside_build(server);
}
#[cfg(feature = "testing")]
pub use autofix::review::testing as review_testing;
pub use autofix::{FIX_TOOLS, ci_config_paths, ci_prompt, fix_ci, push_approval};
pub use bench::Bench;
pub use downloads::Downloads;
pub use endpoint::EndpointFile;
pub use environments::{EnvironmentError, Environments};
pub use github_token::{EnvToken, GhThenEnv, SecretToken, daemon_github};
pub use initiative::{InitiativeBook, Outcome as InitiativeOutcome};
pub use lifetime::{RunMarker, log_panics};
pub use load::{LoadMonitor, ManualLoad, Sample, classify};
pub use local::LocalRuntime;
pub use model_config::{
    reload_app_file as reload_models_file, watch_app_file as watch_models_file,
};
pub use openai::OpenAiApi;
pub use pets::PetEngine;
pub use phone::{Devices, MAX_PAIR_FAILURES};
pub use pr_monitor::{PrMonitor, disable_before_push as disable_auto_merge_before_push};
pub use project_agent::ProjectAgents;
pub use resources::{ResourceMonitor, Watch as ResourceWatch};
#[cfg(feature = "testing")]
pub use rpc::terminal_gate_testing;
#[cfg(any(test, feature = "testing"))]
pub use rpc::treat_every_caller_as_the_user_for_tests;
pub use rpc::{
    Connection, Deferred, Handled, Subscription, TerminalCaller, TerminalFrames, TerminalGate,
    next_event,
};
pub use scheduler::Scheduler;
pub use server::{serve, serve_ipc};
pub use state::OwnedRecord;
mod turn_watch;
pub use state::{CreateError, DaemonState, SessionMarks, SessionOptions};
pub use token::AccessToken;
pub use writers::GitWriterTrees;

/// The release tag and short commit this build came from (`0.2.281-experimental (223a0d02)`;
/// `0.2.0-dev (<commit or unknown>)` for a local build). `--version` prints it and the handshake
/// reports it as the daemon's version.
pub const BUILD_VERSION: &str = env!("IMPERIUM_BUILD_VERSION_STRING");

/// The hidden `pty-supervisor` subcommand: on Linux each terminal's PTY child is the daemon's
/// own executable re-run through `/proc/self/exe`. Call it first thing in `main`, before a runtime,
/// logging or configuration exist; it never returns when asked to supervise, and does nothing
/// otherwise (or off Linux).
pub fn run_pty_supervisor_if_asked() {
    #[cfg(target_os = "linux")]
    {
        let mut args = std::env::args_os().skip(1);
        if args
            .next()
            .is_some_and(|argument| argument == imperium_pty::supervisor::SUBCOMMAND)
        {
            std::process::exit(imperium_pty::supervisor::run(args));
        }
    }
}

/// The hidden `runtime-promote` subcommand: the elevated run of a machine-wide llama.cpp install
/// (`imperium_local::runtime_shared::run_helper`), started by the daemon after the user approved
/// the install and the administrator prompt. Call it first thing in `main`; it never returns when
/// asked, and does nothing otherwise.
pub fn run_runtime_promote_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|argument| argument == imperium_local::runtime_shared::HELPER_ARG)
    {
        std::process::exit(imperium_local::runtime_shared::run_helper(args.collect()));
    }
}

/// The hidden `limit` subcommand: `imperium-core limit --memory 4G -- <command>` runs one command
/// in a cap unit and returns its exit code, and on Linux it is also the launcher every unit
/// starts through (`--cgroup`, `--rlimit-data`). Call it first thing in `main`, before a runtime,
/// logging or configuration exist; it never returns when asked, and does nothing otherwise.
pub fn run_limit_if_asked() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|argument| argument == "limit") {
        std::process::exit(imperium_limits::cli::run(
            args.collect(),
            &[std::ffi::OsString::from("limit")],
        ));
    }
}
mod unattended;
pub use eval::evaluation;
pub use eval::suite as eval_suite;
pub use eval::trace as eval_trace;
pub use eval::{run_sandbox_launcher_if_asked, set_sandbox_launcher};
