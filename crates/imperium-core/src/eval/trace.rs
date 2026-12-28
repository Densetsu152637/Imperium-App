//! The headless evaluation trace: what one headless task bound, ran, spent and delivered, and
//! the rules that refuse a trace whose accounting does not add up
//! (docs/03-agent-engine.md#headless-evaluation-trace).
//!
//! This is a schema and its validator. Nothing here runs a model, a tool or a command. A trace is
//! untrusted input: every name is a short identifier without spaces and every unknown field is
//! refused, so no prose (a model's private thought among it) can be kept in one. What the run was
//! meant to use comes from the caller ([`Frozen`]), never from the trace.

mod check;
mod freeze;
#[cfg(test)]
mod tests;
mod types;

pub use check::{check, check_set};
pub use freeze::{Freeze, FrozenWorkflow, freeze};
pub use types::*;
