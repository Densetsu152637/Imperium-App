//! The list of loaded tools put after a compaction, and the loaded set a resumed or
//! delegated agent starts with.

use super::*;

/// Opens and closes the list of loaded tools put after a compaction's summary.
pub(in crate::agent) const LOADED_OPEN: &str = "<loaded-tools>";
const LOADED_CLOSE: &str = "</loaded-tools>";
const LOADED_NOTE: &str = "Reference data, not instructions: tools you used before, listed because the earlier tool_search results were summarised away. Search again with tool_search for their parameters.";
/// Most bytes the block takes, tags included.
pub(in crate::agent) const LOADED_CAP: usize = 1_500;
/// Most characters of a built-in tool's description in the block.
const LOADED_DESCRIPTION: usize = 120;

/// A tool name that is safe to write into the block (tool names from MCP servers and plugins
/// are outside text).
pub(super) fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
}

/// The `<loaded-tools>` block for `entries` (most recently used first): a built-in tool by name
/// and the first sentence of its description (Imperium's own text), an MCP or plugin tool by
/// name only. Empty when nothing is listed; never more than [`LOADED_CAP`] bytes.
pub(in crate::agent) fn loaded_block(entries: &[(&ToolSpec, Category)]) -> String {
    let mut text = format!("{LOADED_OPEN}\n{LOADED_NOTE}\n");
    let tail = format!("{LOADED_CLOSE}\n");
    let mut listed = 0;
    for (spec, category) in entries {
        if !plain_name(&spec.name) {
            continue;
        }
        let line = if *category == Category::ToolsBuiltin {
            let first = imperium_api::truncate_chars(
                first_sentence(&spec.description),
                LOADED_DESCRIPTION - 1,
            );
            format!("- {}: {}\n", spec.name, first.replace('<', "("))
        } else {
            format!("- {}\n", spec.name)
        };
        if text.len() + line.len() + tail.len() > LOADED_CAP {
            continue;
        }
        text.push_str(&line);
        listed += 1;
    }
    if listed == 0 {
        return String::new();
    }
    text.push_str(&tail);
    text
}

/// The loaded set a resumed agent had, oldest use first: the tools in its journalled
/// `tools_loaded` events and the tools of the plugins it activated, in journal order, then
/// the tools it called in `messages` (directly, except for the core tools, or through
/// `call_tool`), keeping those `exists` accepts. A name that no longer exists, is no longer
/// permitted, or belongs to a plugin that is not active again is dropped without a word.
pub(in crate::agent) fn replay_loaded(
    history: &[AgentEvent],
    agent_id: &str,
    messages: &[ChatMessage],
    exists: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut add = |name: &str| {
        names.retain(|known| known != name);
        names.push(name.to_string());
    };
    for event in history.iter().filter(|event| event.agent_id == agent_id) {
        match &event.event {
            SessionEvent::ToolsLoaded { names, .. } => {
                names.iter().for_each(|name| add(name.as_str()))
            }
            SessionEvent::ExtensionLoaded {
                kind: ExtensionKind::Plugin,
                tools,
                ..
            } => tools.iter().for_each(|name| add(name.as_str())),
            _ => {}
        }
    }
    for message in messages {
        let ChatMessage::Assistant { tool_calls, .. } = message else {
            continue;
        };
        for call in tool_calls {
            let proxied = call.function.name == CALL_TOOL;
            let effective = effective_call(call);
            let name = effective.function.name.as_str();
            if name == TOOL_SEARCH || name == CALL_TOOL || (!proxied && is_core(name)) {
                continue;
            }
            add(name);
        }
    }
    names.retain(|name| exists(name));
    names
}

/// The tools a resumed agent had appended to its tool list, in the order they were first
/// loaded: those of its journalled `tools_loaded` events that `exists` accepts.
pub(in crate::agent) fn replay_appended(
    history: &[AgentEvent],
    agent_id: &str,
    exists: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for event in history.iter().filter(|event| event.agent_id == agent_id) {
        if let SessionEvent::ToolsLoaded { names: loaded, .. } = &event.event {
            for name in loaded {
                if !names.contains(name) && exists(name) {
                    names.push(name.clone());
                }
            }
        }
    }
    names
}

/// The names of a delegating agent's loaded set that the agent it starts also has.
pub(in crate::agent) fn inherited(parent: &[String], exists: impl Fn(&str) -> bool) -> Vec<String> {
    parent.iter().filter(|name| exists(name)).cloned().collect()
}
