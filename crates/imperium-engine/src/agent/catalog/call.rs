//! The loader's calls: how a `call_tool` call reads as the inner tool's call.

use std::borrow::Cow;

use serde_json::Value;

use super::*;

/// The arguments of a `call_tool` call as the inner tool reads them: an object, a string of
/// JSON, or nothing.
pub(super) fn inner_arguments(arguments: Value) -> String {
    match arguments {
        Value::Null => "{}".to_string(),
        Value::String(text) if text.trim().is_empty() => "{}".to_string(),
        Value::String(text) => text,
        other => other.to_string(),
    }
}

/// A call's arguments as the model sent them, a `call_tool` wrapper included: for storing,
/// rewriting and searching that text. What a call is comes from [`effective_call`].
pub(crate) fn sent_arguments(call: &ToolCall) -> &str {
    &call.function.arguments
}

/// Replaces the text [`sent_arguments`] reads.
pub(crate) fn set_sent_arguments(call: &mut ToolCall, text: String) {
    call.function.arguments = text;
}

/// The call a stored call stands for: the inner tool's name and arguments for a `call_tool`
/// call, the call itself for any other (or for a `call_tool` call whose arguments cannot be
/// read, which ran as nothing). The conversation keeps the outer call, so every place that
/// reads calls back out of messages by name goes through this.
pub(crate) fn effective_call(call: &ToolCall) -> Cow<'_, ToolCall> {
    if call.function.name != CALL_TOOL {
        return Cow::Borrowed(call);
    }
    #[derive(Deserialize)]
    struct Args {
        name: String,
        #[serde(default)]
        arguments: Value,
    }
    let Ok(args) = serde_json::from_str::<Args>(&call.function.arguments) else {
        return Cow::Borrowed(call);
    };
    let name = args.name.trim();
    if name.is_empty() || name == CALL_TOOL || name == TOOL_SEARCH {
        return Cow::Borrowed(call);
    }
    let mut inner = call.clone();
    inner.function.name = name.to_string();
    inner.function.arguments = inner_arguments(args.arguments);
    Cow::Owned(inner)
}
