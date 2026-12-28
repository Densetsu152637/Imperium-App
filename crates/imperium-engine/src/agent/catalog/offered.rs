//! What is offered directly while loading is on: the core tools and the two loader tools.

use super::loaded::plain_name;
use super::*;

/// The tools offered directly while loading is on, in the order of the full list: the file and
/// command tools, and the loop's own protocol tools when the agent has them.
const CORE_TOOLS: [&str; 16] = [
    "read_file",
    "write_file",
    "edit_file",
    "list_dir",
    "glob",
    "grep",
    "run_command",
    "run_script",
    "context_load",
    LOAD_SKILL,
    ACTIVATE_PLUGIN,
    "request_clarification",
    "update_state",
    // A run on a shared board is the user's opt-in (`harness.peer_board`) and runs on the local
    // model, which is what turns loading on: hidden, the board would go unused.
    crate::board::RUN_BOARD,
    crate::board::BOARD_READ,
    crate::board::BOARD_POST,
];

/// The core tools a lean persistent agent (`Agent::is_lean`) loads on demand too: the file
/// and command tools it keeps can do their work.
pub(in crate::agent) const RARE_CORE_TOOLS: [&str; 4] =
    ["list_dir", "glob", "run_script", ACTIVATE_PLUGIN];

/// What the system prompt says about the two loader tools while loading is on.
pub(in crate::agent) const LOADER_SENTENCE: &str = "Tools that are not in your tool list are used in two steps: tool_search finds them and shows their parameters, and call_tool runs one by name with those arguments.";

/// A loader costs more than it saves when fewer tools than this are deferred.
pub(super) const MIN_DEFERRED: usize = 3;

/// The largest context, in tokens, that counts as small. The full tool list takes about 10,700
/// tokens in a session with the usual integrations, the system prompt about 3,000 and the
/// workflow's loaded references up to 10,000. A compaction aims at about half the window, so at
/// this size it still leaves about 9,700 tokens for the task, a summary and the recent messages;
/// at 43,000 it leaves none.
pub(in crate::agent) const SMALL_CONTEXT_TOKENS: u64 = 65_536;

/// Whether a context window of `window` tokens is small: tools are then loaded on demand with
/// `harness.tool_loading = "auto"`. A window nobody knows counts as small, the safe side.
pub(in crate::agent) fn is_small_context(window: Option<u64>) -> bool {
    window.is_none_or(|window| window <= SMALL_CONTEXT_TOKENS)
}

/// Whether the tool is offered directly while loading is on.
pub(in crate::agent) fn is_core(name: &str) -> bool {
    CORE_TOOLS.contains(&name)
}

/// The names kept in the offered list while loading is on.
pub(in crate::agent) fn core_names() -> Vec<String> {
    CORE_TOOLS.iter().map(|name| (*name).to_string()).collect()
}

/// The `call_tool` tool as the model sees it.
pub(in crate::agent) fn call_tool_spec() -> ToolSpec {
    tool_spec(contract::call_tool())
}

/// Most characters of one index line.
pub(super) const INDEX_LINE: usize = 100;
/// Most bytes of MCP and plugin tool names listed in the description.
const OUTSIDE_NAMES: usize = 1_500;

/// The index line of a deferred built-in tool: its name and the first sentence of its
/// description, at most [`INDEX_LINE`] characters.
pub(super) fn index_line(name: &str, description: &str) -> String {
    let line = format!("- {name}: {}", first_sentence(description));
    // `truncate_chars` adds an ellipsis to what it cuts.
    imperium_api::truncate_chars(&line, INDEX_LINE - 1)
}

/// `tool_search` with its description fixed when the session starts: one line for each
/// deferred built-in tool (`builtin`: name and description, Imperium's own text), then the
/// MCP and plugin tools by name only (`outside`). Text a server or plugin wrote never
/// enters it, and a name that is not plain is left out.
pub(super) fn tool_search_spec(builtin: &[(String, String)], outside: &[String]) -> ToolSpec {
    let definition = contract::tool_search();
    let mut description = format!(
        "{} A tool it shows also joins your tool list, so you can then call it by its own name. \
         It finds the tools of connected MCP servers and activated plugins too.",
        definition.description
    );
    if !builtin.is_empty() {
        description.push_str(" Tools you can reach this way:");
        for (name, text) in builtin {
            description.push('\n');
            description.push_str(&index_line(name, text));
        }
    }
    let mut names = String::new();
    let mut left = 0;
    for name in outside.iter().filter(|name| plain_name(name)) {
        if names.len() + name.len() + 2 > OUTSIDE_NAMES {
            left += 1;
            continue;
        }
        if !names.is_empty() {
            names.push_str(", ");
        }
        names.push_str(name);
    }
    if !names.is_empty() {
        description.push_str("\nTools of MCP servers and plugins, by name: ");
        description.push_str(&names);
        if left > 0 {
            description.push_str(&format!(" and {left} more: search for them"));
        }
    }
    ToolSpec {
        name: definition.name.into(),
        description,
        parameters: definition.parameters,
    }
}

/// The positions in `specs` of the tools that are deferred while loading is on, with the
/// default core (an agent decides its own: `Agent::deferred_of`).
#[cfg(test)]
pub(in crate::agent) fn deferred_indices(specs: &[ToolSpec]) -> Vec<usize> {
    specs
        .iter()
        .enumerate()
        .filter(|(_, spec)| !is_core(&spec.name))
        .map(|(index, _)| index)
        .collect()
}
