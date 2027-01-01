//! One turn of an agent: the native loop that calls the model and runs its tool calls until it
//! answers without tools, or the session's Ratio harness running the turn instead.
//!
//! - [`run`]: the loop and what a step does around its model call;
//! - [`model_call`]: one call's request, streaming and retries;
//! - [`tool_round`]: an answer's tool calls and the loop guard;
//! - [`growing_pool`]: a local model whose KV pool is smaller than its window;
//! - [`steering`]: the safe point between calls (steering, pause, stop, background yield);
//! - [`cancel`]: ending the running turn on request, and closing what it left open;
//! - [`access`]: clients, local slots, budgets and a call's accounting;
//! - [`prompt`]: the harness state and the swappable tail of the system prompt;
//! - [`dereference`]: the harness's rewrite step;
//! - [`ratio_run`], [`ratio_events`], [`ratio_reads`]: a turn driven by a Ratio harness;
//! - [`support`]: small helpers (wait reasons, usage and cost sums).

use super::*;

mod access;
mod cancel;
mod dereference;
mod growing_pool;
mod model_call;
mod prompt;
mod ratio_events;
mod ratio_loop;
mod ratio_reads;
mod ratio_run;
mod run;
mod steering;
mod support;
mod tool_round;

pub(super) use model_call::{Called, ModelCall};
pub(crate) use ratio_loop::{RatioLoopWatch, turn_token};
pub(crate) use run::DECLINED_NOTICE;
use support::thinking_finished;
pub(super) use support::{Streamed, TurnCost, add_cost, add_usage, maybe_signalled, signalled};
