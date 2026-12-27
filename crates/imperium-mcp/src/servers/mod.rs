//! A session's MCP servers: starting them, listing their tools, and calling them.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

use crate::extras::ToolKind;
pub(crate) use handshake::{MAX_DESCRIPTION_CHARS, MAX_PROMPT_ARGUMENTS, MAX_PROMPT_NAME_CHARS};
#[cfg(test)]
use limits::{RESTART_WINDOW, RESTARTS};
pub use pool::{CHILD_MARK, CLEAN_ENV, Failed, McpServers};
#[cfg(test)]
use server::Restarts;
pub use spawn::{NEEDS_SIGN_IN, is_own_bridge, plugin_child_env};

mod handshake;
mod limits;
mod pool;
pub(crate) mod runtime;
pub use runtime::{McpConnections, McpRuntime, RuntimeStatus};
mod server;
mod spawn;
#[cfg(test)]
mod tests;

/// How to reach a server.
#[derive(Clone, PartialEq, Eq)]
pub enum Launch {
    /// A local process speaking MCP on stdin and stdout.
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
        cwd: Option<PathBuf>,
    },
    /// A streamable-HTTP endpoint.
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

/// Names, never values: what `Debug` shows of a launch's environment and headers, which may hold
/// secrets.
struct Hidden<'a>(Vec<&'a str>);

impl std::fmt::Debug for Hidden<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|name| (name, &"<hidden>")))
            .finish()
    }
}

/// `Debug` shows the names of the environment and headers but not their values.
impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Launch::Stdio {
                command,
                args,
                env,
                cwd,
            } => f
                .debug_struct("Stdio")
                .field("command", command)
                .field("args", args)
                .field(
                    "env",
                    &Hidden(env.iter().map(|(key, _)| key.as_str()).collect()),
                )
                .field("cwd", cwd)
                .finish(),
            Launch::Http { url, headers } => f
                .debug_struct("Http")
                .field("url", url)
                .field(
                    "headers",
                    &Hidden(headers.iter().map(|(key, _)| key.as_str()).collect()),
                )
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSpec {
    /// Unique per session; tools are named `mcp__<name>__<tool>`.
    pub name: String,
    pub launch: Launch,
    /// Inline resource caps from the user's own configuration.
    pub caps: imperium_tools::McpCaps,
    /// The cap class of a stdio server's unit; `None` is the `mcp` class. Only Imperium's own
    /// built-in servers set it, never a configuration or a project file.
    pub cap_class: Option<imperium_tools::CapClass>,
    /// Tools that run without asking (by MCP tool name, or `*` for all).
    pub allow: Vec<String>,
    pub timeout: Duration,
    /// Whether the server may ask the session's model to write replies (sampling). Each
    /// request still waits for the user's approval; off unless the user's own config turns it on.
    pub sampling: bool,
    /// Tools the user's own configuration marks read-only, by MCP tool name. Never what a server
    /// says of itself, and never from a project's file.
    pub read_only: Vec<String>,
}

/// A tool offered by a connected server.
#[derive(Debug, Clone, PartialEq)]
pub struct McpTool {
    pub server: String,
    pub name: String,
    /// `mcp__<server>__<tool>`, the name models call.
    pub qualified: String,
    pub description: String,
    pub input_schema: Value,
    /// Runs without the user's approval (from the server's `allow` list).
    pub allowed: bool,
    /// The user's own configuration marks it read-only.
    pub read_only: bool,
    /// The server says the tool only reads (`annotations.readOnlyHint`). A claim by a server
    /// the user does not control: it only lets calls overlap other reads, and no permission,
    /// plan-mode or `read_only` decision looks at it.
    pub hinted_read_only: bool,
    /// One of the server's own tools, or an extra tool for its resources or prompts.
    pub kind: ToolKind,
}

/// `mcp__<server>__<tool>`, with characters model APIs reject replaced and the length capped
/// at 64.
pub fn qualified_name(server: &str, tool: &str) -> String {
    let clean = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut name = format!("mcp__{}__{}", clean(server), clean(tool));
    name.truncate(64);
    name
}

/// The text of a tool result's content blocks; non-text blocks are described.
fn content_text(result: &Value) -> String {
    let blocks = result.get("content").and_then(Value::as_array);
    let mut parts: Vec<String> = blocks
        .into_iter()
        .flatten()
        .map(|block| match block.get("type").and_then(Value::as_str) {
            Some("text") => block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            Some("resource") => block
                .pointer("/resource/text")
                .and_then(Value::as_str)
                .map_or_else(
                    || {
                        format!(
                            "[resource {}]",
                            block.pointer("/resource/uri").unwrap_or(&Value::Null)
                        )
                    },
                    str::to_string,
                ),
            Some(kind) => format!(
                "[{kind} {}]",
                block
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("content")
            ),
            None => String::new(),
        })
        .collect();
    if parts.is_empty()
        && let Some(structured) = result.get("structuredContent")
    {
        parts.push(structured.to_string());
    }
    parts.join("\n")
}
