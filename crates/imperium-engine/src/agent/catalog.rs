//! Reactive tool loading: with `harness.tool_loading`
//! on, an agent is offered a small fixed list (the core tools, `tool_search` and `call_tool`)
//! and reaches every other tool of its universe by searching for it and calling it by name.
//!
//! The universe is the list the agent is offered with loading off (`Agent::tool_universe`);
//! the offered list is derived from it (`Agent::tool_offered`) and does not change within a
//! session. Every call is dispatched against the universe as it is when the call runs.

#[cfg(test)]
use serde_json::Value;

use super::*;

/// The proxy tool that finds tools outside the offered list.
pub(crate) const TOOL_SEARCH: &str = "tool_search";
/// The proxy tool that runs a tool outside the offered list.
pub(crate) const CALL_TOOL: &str = "call_tool";

mod call;
mod loaded;
mod offered;
mod search;
mod session;
#[cfg(test)]
mod tests;

pub(crate) use call::{effective_call, sent_arguments, set_sent_arguments};
use call::inner_arguments;
pub(in crate::agent) use loaded::*;
pub(in crate::agent) use offered::*;
pub(crate) use search::*;

/// A stored call to `name`, for the tests of the code that reads calls back.
#[cfg(test)]
pub(crate) fn test_call(id: &str, name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        kind: "function".into(),
        function: imperium_api::FunctionCall {
            name: name.into(),
            arguments: arguments.into(),
        },
    }
}

/// A stored `call_tool` call to `inner` with `arguments`, for the same tests.
#[cfg(test)]
pub(crate) fn test_proxied(id: &str, inner: &str, arguments: Value) -> ToolCall {
    test_call(
        id,
        CALL_TOOL,
        &serde_json::json!({"name": inner, "arguments": arguments}).to_string(),
    )
}
