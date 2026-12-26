//! One module per `imperium` subcommand group: the group's clap subcommand enum and the
//! function that runs it. `main::run` only chooses the module.

pub(crate) mod agents;
pub(crate) mod api;
pub(crate) mod approvals;
pub(crate) mod auto_mode;
pub(crate) mod cloud;
pub(crate) mod config;
pub(crate) mod daemon;
pub(crate) mod direct;
pub(crate) mod env;
pub(crate) mod harness;
pub(crate) mod limits;
pub(crate) mod mcp;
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
pub(crate) mod workflow;
pub(crate) mod workspaces;
