//! What agents may do: permission rules and modes, the safety floor, and the profile of a
//! persistent agent. The tools in `imperium-tools` ask this crate before they act, and the
//! engine and the daemon use the same decisions.

#![warn(unreachable_pub)]

pub mod auto_scope;
pub mod browser_sites;
mod floor;
mod git_rules;
#[cfg(test)]
mod golden_tests;
pub mod migrate;
pub mod old_runtime;
pub mod packs;
pub mod permissions;
pub mod profile;
#[cfg(test)]
mod reach_tests;
pub mod read_only;
pub mod rules;
pub mod scope;
pub mod settings;

pub use profile::{AgentProfile, Allowlist, ProfileRules, SHELL_TOOLS, ToolSource};
