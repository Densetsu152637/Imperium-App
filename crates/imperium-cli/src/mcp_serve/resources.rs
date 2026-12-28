//! MCP resources: what a client can attach to its context without a tool call. The harness
//! offers the transcript and the tool log of each session this server started; `--tools` offers
//! the memory index.
//!
//! There is no read path of its own here. A session resource is `get_transcript` or
//! `get_tool_log` with the same ownership check, and the memory index is the bridge session's
//! own `memory_read` tool, so the permission rules apply to it as to any call. A URI that is
//! not one of these exactly, or belongs to the other mode, is refused before the daemon is
//! asked anything. Every body is inside the untrusted frame.

use imperium_protocol::jsonrpc::codes;
use serde_json::{Value, json};

use super::{Hub, get_tool_log, get_transcript, own_session};
use crate::mcp_bridge::untrusted;

/// MCP's code for a resource that does not exist, or is not the caller's.
const NOT_FOUND: i64 = -32002;
/// Entries of one page of a list.
const PAGE: usize = 50;
const MEMORY_INDEX: &str = "imperium://memory/index";

/// The JSON-RPC error code and message of a request that is not answered.
type Refusal = (i64, String);

#[derive(Debug, PartialEq, Eq)]
enum Target<'a> {
    MemoryIndex,
    Transcript(&'a str),
    ToolLog(&'a str),
}

/// Answers `resources/list`, `resources/templates/list` or `resources/read`.
pub(super) async fn handle(hub: &Hub, method: &str, params: &Value) -> Result<Value, Refusal> {
    match method {
        "resources/list" => page("resources", listed(hub), params),
        "resources/templates/list" => page("resourceTemplates", templates(hub), params),
        "resources/read" => read(hub, params).await,
        other => Err((
            i64::from(codes::METHOD_NOT_FOUND),
            format!("method not found: {other}"),
        )),
    }
}

fn listed(hub: &Hub) -> Vec<Value> {
    if hub.bridge.is_some() {
        return vec![json!({
            "uri": MEMORY_INDEX,
            "name": "Memory index",
            "description": "The environment's Memory.md, as the memory_read tool gives it.",
            "mimeType": "text/plain",
        })];
    }
    let mut ids: Vec<String> = hub
        .started
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .cloned()
        .collect();
    ids.sort();
    ids.iter()
        .flat_map(|id| {
            [
                json!({
                    "uri": format!("imperium://session/{id}/transcript"),
                    "name": format!("Transcript of session {id}"),
                    "mimeType": "text/markdown",
                }),
                json!({
                    "uri": format!("imperium://session/{id}/tools"),
                    "name": format!("Tool log of session {id}"),
                    "mimeType": "text/plain",
                }),
            ]
        })
        .collect()
}

fn templates(hub: &Hub) -> Vec<Value> {
    if hub.bridge.is_some() {
        return Vec::new();
    }
    vec![
        json!({
            "uriTemplate": "imperium://session/{session_id}/transcript",
            "name": "Session transcript",
            "description": "The transcript of a session this server started.",
            "mimeType": "text/markdown",
        }),
        json!({
            "uriTemplate": "imperium://session/{session_id}/tools",
            "name": "Session tool log",
            "description": "The newest tool calls of a session this server started.",
            "mimeType": "text/plain",
        }),
    ]
}

/// One page of `items` under `key`; the cursor is the index the next page starts at.
fn page(key: &str, items: Vec<Value>, params: &Value) -> Result<Value, Refusal> {
    let start = match &params["cursor"] {
        Value::Null => 0,
        cursor => cursor
            .as_str()
            .and_then(|cursor| cursor.parse::<usize>().ok())
            .filter(|start| (1..items.len()).contains(start))
            .ok_or_else(|| (i64::from(codes::INVALID_PARAMS), "unknown cursor".into()))?,
    };
    let end = items.len().min(start + PAGE);
    let mut result = json!({key: items[start..end]});
    if end < items.len() {
        result["nextCursor"] = json!(end.to_string());
    }
    Ok(result)
}

/// The resource `uri` names, if it is one of the exact shapes: a session id holds only letters,
/// digits, `-` and `_`, so no path can climb out of its place.
fn parse(uri: &str) -> Option<Target<'_>> {
    let path = uri.strip_prefix("imperium://")?;
    let is_id = |id: &str| {
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    };
    match path.split('/').collect::<Vec<_>>().as_slice() {
        ["memory", "index"] => Some(Target::MemoryIndex),
        ["session", id, "transcript"] if is_id(id) => Some(Target::Transcript(id)),
        ["session", id, "tools"] if is_id(id) => Some(Target::ToolLog(id)),
        _ => None,
    }
}

async fn read(hub: &Hub, params: &Value) -> Result<Value, Refusal> {
    let uri = params["uri"]
        .as_str()
        .ok_or_else(|| (i64::from(codes::INVALID_PARAMS), "uri is required".into()))?;
    let unknown = || (NOT_FOUND, "unknown resource".to_string());
    let failed = |message| (i64::from(codes::INTERNAL_ERROR), message);
    let (mime, text) = match (parse(uri).ok_or_else(unknown)?, &hub.bridge) {
        (Target::MemoryIndex, Some(bridge)) => (
            "text/plain",
            bridge.memory_index(hub).await.map_err(failed)?,
        ),
        (Target::Transcript(id), None) => {
            own_session(hub, id).map_err(|message| (NOT_FOUND, message))?;
            let exported = get_transcript(hub, &json!({"session_id": id}))
                .await
                .map_err(failed)?;
            ("text/markdown", transcript(&exported))
        }
        (Target::ToolLog(id), None) => {
            own_session(hub, id).map_err(|message| (NOT_FOUND, message))?;
            let log = get_tool_log(hub, &json!({"session_id": id}))
                .await
                .map_err(failed)?;
            let body = serde_json::to_string_pretty(&log).unwrap_or_default();
            ("text/plain", untrusted("get_tool_log", &body))
        }
        _ => return Err(unknown()),
    };
    Ok(json!({"contents": [{"uri": uri, "mimeType": mime, "text": text}]}))
}

/// The framed text of what `get_transcript` returned: already cut to its limit.
fn transcript(exported: &Value) -> String {
    let mut body = String::new();
    if let Some(omitted) = exported["omitted_chars"].as_u64().filter(|left| *left > 0) {
        body = format!("({omitted} earlier characters left out)\n");
    }
    body.push_str(exported["content"].as_str().unwrap_or_default());
    if let Some(warning) = exported["warning"].as_str() {
        body.push('\n');
        body.push_str(warning);
    }
    untrusted("get_transcript", &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_resource_uris_parse() {
        assert_eq!(parse(MEMORY_INDEX), Some(Target::MemoryIndex));
        assert_eq!(
            parse("imperium://session/0a1f/transcript"),
            Some(Target::Transcript("0a1f"))
        );
        assert_eq!(
            parse("imperium://session/0a1f/tools"),
            Some(Target::ToolLog("0a1f"))
        );
        for uri in [
            "imperium://session/../transcript",
            "imperium://session/a/../b/tools",
            "imperium://session//tools",
            "imperium://session/a%2e%2e/tools",
            "imperium://session/a/tools?x=1",
            "imperium://memory/index/",
            "imperium://memory/../index",
            "file:///memory/index",
            "IMPERIUM://memory/index",
        ] {
            assert_eq!(parse(uri), None, "{uri}");
        }
    }

    #[test]
    fn a_list_is_paged_by_its_cursor() {
        let items: Vec<Value> = (0..PAGE + 2).map(|n| json!(n)).collect();
        let first = page("resources", items.clone(), &json!({})).unwrap();
        assert_eq!(first["resources"].as_array().unwrap().len(), PAGE);
        let next = json!({"cursor": first["nextCursor"]});
        let second = page("resources", items.clone(), &next).unwrap();
        assert_eq!(second["resources"], json!([PAGE, PAGE + 1]));
        assert!(second.get("nextCursor").is_none());
        for cursor in [json!("x"), json!("0"), json!("999"), json!(1)] {
            let refused = page("resources", items.clone(), &json!({"cursor": cursor}));
            assert_eq!(refused.unwrap_err().0, -32602, "{cursor}");
        }
    }
}
