//! The MCP handshake and the listing of what a server offers.

use super::{McpTool, ServerSpec, qualified_name};
use crate::client::{Client, McpError, PROTOCOL_VERSION};
use crate::extras::{self, ToolKind};
use imperium_api::PromptInfo;
use serde_json::{Value, json};

/// Every tool the server offers itself, following `nextCursor`.
async fn list_tools(client: &Client, spec: &ServerSpec) -> Result<Vec<McpTool>, McpError> {
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |c| json!({"cursor": c}));
        let page = client.request("tools/list", params).await?;
        for tool in page
            .get("tools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = tool.get("name").and_then(Value::as_str) else {
                continue;
            };
            tools.push(McpTool {
                server: spec.name.clone(),
                name: name.to_string(),
                qualified: qualified_name(&spec.name, name),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                input_schema: tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"})),
                allowed: spec
                    .allow
                    .iter()
                    .any(|allowed| allowed == "*" || allowed == name),
                read_only: spec.read_only.iter().any(|marked| marked == name),
                // Not for a server that may sample: a call run ahead has no sampler.
                hinted_read_only: !spec.sampling
                    && tool.pointer("/annotations/readOnlyHint") == Some(&Value::Bool(true)),
                kind: ToolKind::Remote,
            });
        }
        cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    Ok(tools)
}

/// Adds the tools that list and read the resources and prompts of a server that offers them.
fn add_extra_tools(tools: &mut Vec<McpTool>, capabilities: &Value, spec: &ServerSpec) {
    // A server that offers resources or prompts gets tools to list and read them. They are
    // named like its own tools, so the agent's MCP allowlist, the local-files lock, the
    // permission rules, and the server's `allow` list govern them the same way.
    let extra = [
        (
            "resources",
            [ToolKind::ResourcesList, ToolKind::ResourcesRead],
        ),
        ("prompts", [ToolKind::PromptsList, ToolKind::PromptsGet]),
    ];
    for (capability, kinds) in extra {
        if capabilities.get(capability).is_none() {
            continue;
        }
        for kind in kinds {
            let Some(name) = kind.tool_name() else {
                continue;
            };
            let qualified = qualified_name(&spec.name, name);
            // A tool of the server's own with the same name wins.
            if tools.iter().any(|tool| tool.qualified == qualified) {
                continue;
            }
            tools.push(McpTool {
                server: spec.name.clone(),
                name: name.to_string(),
                qualified,
                description: kind.description().to_string(),
                input_schema: kind.schema(),
                allowed: spec
                    .allow
                    .iter()
                    .any(|allowed| allowed == "*" || allowed == name),
                read_only: spec.read_only.iter().any(|marked| marked == name),
                hinted_read_only: false,
                kind,
            });
        }
    }
}

/// The name `imperium mcp-serve` gives itself in the handshake.
const OWN_SERVER: &str = "imperium";

/// The MCP handshake, then the tools the server offers and the prompts it offers as slash
/// commands.
pub(super) async fn initialize(
    client: &Client,
    spec: &ServerSpec,
) -> Result<(Vec<McpTool>, Vec<PromptInfo>), McpError> {
    let init = client
        .request(
            "initialize",
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": if spec.sampling { json!({"sampling": {}}) } else { json!({}) },
                "clientInfo": {"name": "imperium", "version": env!("CARGO_PKG_VERSION")},
            }),
        )
        .await?;
    let Some(capabilities) = init.get("capabilities") else {
        return Err(McpError::Protocol(
            "initialize returned no capabilities".into(),
        ));
    };
    // Imperium's own server, reached over any transport (`mcp-serve --http`, a proxy to it): a
    // session that used it would call back into the daemon it runs in.
    if init.pointer("/serverInfo/name").and_then(Value::as_str) == Some(OWN_SERVER) {
        return Err(McpError::Protocol(format!(
            "{} is Imperium's own MCP server (`imperium mcp-serve`), which is for other agents \
             to use Imperium: it is not used from inside Imperium, so tool calls cannot loop \
             back into this daemon",
            spec.name
        )));
    }
    client
        .notify("notifications/initialized", json!({}))
        .await?;
    let mut tools = list_tools(client, spec).await?;
    add_extra_tools(&mut tools, capabilities, spec);
    // A server that offers prompts also offers them to the user as slash commands. A listing
    // that fails costs the commands, not the server.
    let prompts = if capabilities.get("prompts").is_some() {
        list_prompts(client, &spec.name).await
    } else {
        Vec::new()
    };
    Ok((tools, prompts))
}

/// Most pages of `prompts/list` read, so a server that never ends its listing cannot hold up
/// the session's start.
pub(super) const MAX_PROMPT_PAGES: usize = 20;

/// Most prompts kept per server as slash commands.
pub(super) const MAX_PROMPTS_PER_SERVER: usize = 200;

/// Most arguments kept per prompt.
pub(crate) const MAX_PROMPT_ARGUMENTS: usize = 32;

/// Most characters kept of a prompt's or argument's description (it is shown in a picker).
pub(crate) const MAX_DESCRIPTION_CHARS: usize = 300;

/// Longest name of a prompt or argument kept; a longer one is left out, not cut, so two long
/// names cannot become one.
pub(crate) const MAX_PROMPT_NAME_CHARS: usize = 128;

/// Every prompt of `server` (following `nextCursor`), as slash commands named
/// `mcp__<server>__<prompt>`. A prompt with no name, one whose command name another prompt
/// already has, and anything past the limits is left out; no further page is asked for once
/// [`MAX_PROMPTS_PER_SERVER`] prompts are held.
pub(super) async fn list_prompts(client: &Client, server: &str) -> Vec<PromptInfo> {
    let mut prompts: Vec<PromptInfo> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut cursor: Option<String> = None;
    'pages: for _ in 0..MAX_PROMPT_PAGES {
        let params = cursor
            .as_ref()
            .map_or_else(|| json!({}), |c| json!({"cursor": c}));
        let Ok(page) = client.request("prompts/list", params).await else {
            break;
        };
        for prompt in extras::prompt_infos(&page, server) {
            if seen.insert(prompt.command.clone()) {
                prompts.push(prompt);
                if prompts.len() >= MAX_PROMPTS_PER_SERVER {
                    break 'pages;
                }
            }
        }
        cursor = page
            .get("nextCursor")
            .and_then(Value::as_str)
            .map(str::to_string);
        if cursor.is_none() {
            break;
        }
    }
    prompts
}
