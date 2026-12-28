//! One module per `imperium` subcommand group: the group's clap subcommand enum and the
//! function that runs it. `main::run` only chooses the module.

pub(crate) mod agents;
pub(crate) mod api;
pub(crate) mod approvals;
pub(crate) mod auto_mode;
pub(crate) mod cas;
pub(crate) mod cloud;
pub(crate) mod config;
pub(crate) mod daemon;
pub(crate) mod direct;
pub(crate) mod env;
pub(crate) mod harness;
pub(crate) mod hooks;
pub(crate) mod limits;
pub(crate) mod lookup;
pub(crate) mod mcp;
pub(crate) mod media;
pub(crate) mod memory;
pub(crate) mod models;
pub(crate) mod mods;
pub(crate) mod pack;
pub(crate) mod permissions;
pub(crate) mod phone;
pub(crate) mod pr;
pub(crate) mod project;
pub(crate) mod remote;
pub(crate) mod runtime;
pub(crate) mod sandbox;
pub(crate) mod schedule;
pub(crate) mod secret;
pub(crate) mod server;
pub(crate) mod session;
pub(crate) mod signing;
pub(crate) mod team;
pub(crate) mod update;
pub(crate) mod workflow;
pub(crate) mod workspaces;

/// The answer of a declared command that this build does not carry out yet: it does nothing and
/// fails, so no script takes it for done.
pub(crate) fn not_available(command: &str) -> anyhow::Result<()> {
    anyhow::bail!("`imperium {command}` is not available in this build")
}
