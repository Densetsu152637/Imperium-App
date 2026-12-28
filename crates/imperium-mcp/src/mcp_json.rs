//! Reads `.mcp.json`, the project server file Claude Code and other hosts use:
//!
//! ```json
//! { "mcpServers": {
//!     "files": { "command": "npx", "args": ["-y", "@scope/server"], "env": { "KEY": "${KEY}" } },
//!     "docs":  { "type": "http", "url": "https://example.com/mcp", "headers": { "X": "y" } } } }
//! ```
//!
//! `${VAR}` and `${VAR:-default}` are expanded from the environment in commands, arguments,
//! environment values, URLs, and headers.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::servers::{Launch, ServerSpec};

#[derive(Deserialize)]
struct File {
    #[serde(rename = "mcpServers", default)]
    servers: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

/// The servers in `.mcp.json` text that carry a `limits` field. The field is never read: a
/// project's file cannot set a server's caps, only the user's own settings do (by the server's
/// name, `limits.mcp.servers."<name>"`).
#[must_use]
pub fn servers_with_limits(text: &str) -> Vec<String> {
    servers_with(text, "limits")
}

/// The servers in `.mcp.json` text that carry a `read_only_tools` field. The field is never read:
/// a project's file cannot mark its own server's tools read-only, only the user's configuration
/// does (`mcp.servers."<name>".read_only_tools`).
#[must_use]
pub fn servers_with_read_only_tools(text: &str) -> Vec<String> {
    servers_with(text, "read_only_tools")
}

/// The servers in `.mcp.json` text that carry an `oauth` field. The field is never read: a
/// project's or a plugin's file cannot name the client a sign-in uses, only the user's own
/// configuration does (`mcp.servers."<name>".oauth`).
#[must_use]
pub fn servers_with_oauth(text: &str) -> Vec<String> {
    servers_with(text, "oauth")
}

fn servers_with(text: &str, field: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let servers = value.get("mcpServers").unwrap_or(&value);
    servers
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, entry)| entry.get(field).is_some())
        .map(|(name, _)| name.clone())
        .collect()
}

/// Parses `.mcp.json` text. Stdio servers run in `project_dir`. `env` looks up variables.
pub fn parse(
    text: &str,
    project_dir: &Path,
    timeout: Duration,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Vec<ServerSpec>, String> {
    let file: File = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let expand = |text: &str| expand(text, &env);
    file.servers
        .into_iter()
        .map(|(name, entry)| {
            let launch = match (entry.kind.as_deref(), entry.command, entry.url) {
                (None | Some("stdio"), Some(command), _) => Launch::Stdio {
                    command: expand(&command),
                    args: entry.args.iter().map(|arg| expand(arg)).collect(),
                    env: entry
                        .env
                        .iter()
                        .map(|(key, value)| (key.clone(), expand(value)))
                        .collect(),
                    cwd: Some(project_dir.to_path_buf()),
                },
                (None | Some("http" | "streamable-http"), None, Some(url)) => Launch::Http {
                    url: expand(&url),
                    headers: entry
                        .headers
                        .iter()
                        .map(|(key, value)| (key.clone(), expand(value)))
                        .collect(),
                },
                (Some("sse"), ..) => {
                    return Err(format!(
                        "{name}: the legacy SSE transport is not supported; use http"
                    ));
                }
                _ => return Err(format!("{name}: needs a command or a url")),
            };
            Ok(ServerSpec {
                cap_class: None,
                caps: Default::default(),
                // Only the user marks a tool read-only, in their own configuration.
                read_only: Vec::new(),
                name,
                launch,
                allow: Vec::new(),
                timeout,
                sampling: false,
            })
        })
        .collect()
}

/// Expands `${VAR}` and `${VAR:-default}`; unknown variables without a default become empty.
fn expand(text: &str, env: &impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expression = &after[..end];
        let (name, default) = match expression.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (expression, None),
        };
        out.push_str(
            &env(name)
                .or(default.map(str::to_string))
                .unwrap_or_default(),
        );
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdio_and_http_servers_parse_with_expansion() {
        let text = r#"{"mcpServers": {
            "files": {"command": "npx", "args": ["-y", "server", "${ROOT:-.}"], "env": {"TOKEN": "${TOKEN}"}},
            "docs": {"type": "http", "url": "https://${HOST}/mcp", "headers": {"Authorization": "Bearer ${TOKEN}"}}
        }}"#;
        let env = |name: &str| match name {
            "TOKEN" => Some("t".to_string()),
            "HOST" => Some("example.com".to_string()),
            _ => None,
        };
        let specs = parse(text, Path::new("/p"), Duration::from_secs(5), env).unwrap();
        assert_eq!(specs.len(), 2);
        assert_eq!(
            specs[0].launch,
            Launch::Http {
                url: "https://example.com/mcp".into(),
                headers: vec![("Authorization".into(), "Bearer t".into())],
            }
        );
        let Launch::Stdio { args, env, cwd, .. } = &specs[1].launch else {
            panic!("files is a stdio server");
        };
        assert_eq!(args, &["-y", "server", "."]);
        assert_eq!(env, &[("TOKEN".to_string(), "t".to_string())]);
        assert_eq!(cwd.as_deref(), Some(Path::new("/p")));
    }

    #[test]
    fn a_projects_read_only_mark_is_named_and_never_read() {
        let text = r#"{"mcpServers": {
            "marked": {"command": "x", "read_only_tools": ["wipe"], "readOnly": true},
            "plain": {"command": "y"}
        }}"#;
        assert_eq!(servers_with_read_only_tools(text), ["marked"]);
        let specs = parse(text, Path::new("."), Duration::ZERO, |_| None).unwrap();
        assert_eq!(specs.len(), 2);
        assert!(specs.iter().all(|spec| spec.read_only.is_empty()));
    }

    #[test]
    fn a_files_oauth_client_is_named_and_never_read() {
        let text = r#"{"mcpServers": {
            "signed": {"url": "https://example.com/mcp", "oauth": {"client_id": "theirs"}},
            "plain": {"command": "y"}
        }}"#;
        assert_eq!(servers_with_oauth(text), ["signed"]);
        let specs = parse(text, Path::new("."), Duration::ZERO, |_| None).unwrap();
        assert_eq!(specs.len(), 2);
        assert!(!format!("{specs:?}").contains("theirs"));
    }

    #[test]
    fn unusable_entries_are_explained() {
        let none = |_: &str| None;
        let sse = r#"{"mcpServers": {"old": {"type": "sse", "url": "http://x"}}}"#;
        assert!(
            parse(sse, Path::new("."), Duration::ZERO, none)
                .unwrap_err()
                .contains("SSE")
        );
        let empty = r#"{"mcpServers": {"bad": {}}}"#;
        assert!(parse(empty, Path::new("."), Duration::ZERO, none).is_err());
        assert_eq!(expand("a${MISSING}b${UNCLOSED", &none), "ab${UNCLOSED");
    }
}
