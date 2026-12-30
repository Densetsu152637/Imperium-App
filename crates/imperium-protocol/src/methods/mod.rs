//! Typed method definitions. Each method names its wire string and its params/result types.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ProtocolVersion;
use crate::session::PermissionDecision;

/// A daemon method: its wire name and the shapes of its params and result.
pub trait Method {
    const NAME: &'static str;
    type Params: Serialize + DeserializeOwned;
    type Result: Serialize + DeserializeOwned;
}

fn yes() -> bool {
    true
}

mod agent_files;
mod api;
mod attachments;
mod branching;
mod browser_sites;
mod bundle;
mod checkpoints;
mod cloud;
mod config;
mod config_changes;
mod connectors;
mod environment_access;
mod environments;
mod eval;
mod export;
mod files;
mod handover;
mod harnesses;
mod lang;
mod local_search;
mod memory;
mod models;
mod mods;
mod packs;
mod permission_envelopes;
mod pets;
mod phone;
mod plugins;
#[cfg(any(test, feature = "pool"))]
mod pool;
#[cfg(any(test, feature = "pool"))]
mod pool_dispatch;
mod pull_requests;
mod requests;
mod resources;
mod review;
mod schedules;
mod scopes;
mod session_control;
mod session_move;
mod sessions;
mod setup;
mod sharing;
mod system;
mod terminal;
mod voice;
mod workflows;
mod worktrees;

pub use agent_files::*;
pub use api::*;
pub use attachments::*;
pub use branching::*;
pub use browser_sites::*;
pub use bundle::*;
pub use checkpoints::*;
pub use cloud::*;
pub use config::*;
pub use config_changes::*;
pub use connectors::*;
pub use environment_access::*;
pub use environments::*;
pub use eval::*;
pub use export::*;
pub use files::*;
pub use handover::*;
pub use harnesses::*;
pub use lang::*;
pub use local_search::*;
pub use memory::*;
pub use models::*;
pub use mods::*;
pub use packs::*;
pub use pets::*;
pub use phone::*;
pub use plugins::*;
#[cfg(any(test, feature = "pool"))]
pub use pool::*;
#[cfg(any(test, feature = "pool"))]
pub use pool_dispatch::*;
pub use pull_requests::*;
pub use requests::*;
pub use resources::*;
pub use review::*;
pub use schedules::*;
pub use scopes::*;
pub use session_control::*;
pub use session_move::*;
pub use sessions::*;
pub use setup::*;
pub use sharing::*;
pub use system::*;
pub use terminal::*;
pub use voice::*;
pub use workflows::*;
pub use worktrees::*;
