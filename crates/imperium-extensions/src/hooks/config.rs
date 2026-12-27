//! Hooks as configuration: `[[hooks]]` entries and Claude Code `hooks.json` files.

use std::collections::BTreeMap;
use std::time::Duration;

use super::run::check_url;
use super::{DEFAULT_HTTP_TIMEOUT, DEFAULT_TIMEOUT, Hook, HookEvent, HttpTarget, MAX_TIMEOUT};
use serde::Deserialize;
use serde_json::Value;

/// `[[hooks]]` entries in Imperium configuration.
#[derive(Debug, Clone, Deserialize)]
pub struct ConfiguredHook {
    /// The event's name, such as `tool.before`.
    pub event: String,
    /// The tool names the hook applies to, `|`-separated; empty or `*` matches every tool.
    #[serde(default)]
    pub matcher: String,
    /// The command to run; or `url`, not both.
    #[serde(default)]
    pub command: String,
    /// An HTTP hook's endpoint (see [`check_url`]).
    #[serde(default)]
    pub url: Option<String>,
    /// An HTTP hook's extra headers; values may use `${secret:name}`.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// How long the hook may run, in seconds; capped at five minutes, with a default when unset.
    #[serde(default)]
    pub timeout_s: Option<u64>,
}

impl ConfiguredHook {
    /// Checks the entry and turns it into a [`Hook`]; `origin` says where it came from.
    pub fn into_hook(self, origin: &str) -> Result<Hook, String> {
        let event = HookEvent::parse(&self.event)
            .ok_or_else(|| format!("unknown hook event {:?}", self.event))?;
        let http = match (self.url, self.command.trim().is_empty()) {
            (Some(url), true) => {
                check_url(&url)?;
                for name in self.headers.keys() {
                    if matches!(
                        name.to_ascii_lowercase().as_str(),
                        "host" | "content-length" | "content-type"
                    ) {
                        return Err(format!("the header {name} cannot be set on a hook"));
                    }
                }
                Some(HttpTarget {
                    url,
                    headers: self.headers,
                })
            }
            (Some(_), false) => return Err("a hook has a command or a url, not both".into()),
            (None, true) => return Err("a hook needs a command or a url".into()),
            (None, false) => None,
        };
        let default = if http.is_some() {
            DEFAULT_HTTP_TIMEOUT
        } else {
            DEFAULT_TIMEOUT
        };
        Ok(Hook {
            event,
            matcher: self.matcher,
            command: self.command,
            args: None,
            http,
            timeout: self
                .timeout_s
                .map_or(default, |s| Duration::from_secs(s).min(MAX_TIMEOUT)),
            cwd: None,
            origin: origin.to_string(),
            may_rewrite: true,
            plugin_env_root: None,
        })
    }
}

/// Claude Code tools that Imperium has no equivalent for. A matcher naming one never matches.
const UNMAPPED_CLAUDE_TOOLS: &[&str] = &["SubagentHandback"];

/// What a `SubagentStop` hook is sent (Claude Code's field names, plus Imperium's `task_id`,
/// `ok` and `report`), for the documentation and the tests.
pub const SUBAGENT_STOP_FIELDS: &[&str] = &[
    "hook_event_name",
    "session_id",
    "cwd",
    "agent_id",
    "agent_type",
    "stop_hook_active",
    "last_assistant_message",
    "task_id",
    "ok",
    "report",
];

/// The fields Claude Code sends a `SubagentStop` hook that Imperium does not: its transcript
/// files and per-prompt state do not exist here.
pub const SUBAGENT_STOP_MISSING: &[&str] = &[
    "transcript_path",
    "agent_transcript_path",
    "permission_mode",
    "prompt_id",
    "effort",
    "scratchpad_dir",
];

/// Entry keys Claude Code defines that Imperium reads, or that change nothing it does.
const KNOWN_ENTRY_KEYS: &[&str] = &[
    "type",
    "command",
    "args",
    "timeout",
    "shell",
    "statusMessage",
];

#[derive(Deserialize)]
struct HooksFile {
    #[serde(default)]
    hooks: BTreeMap<String, Vec<HooksGroup>>,
}
#[derive(Deserialize)]
struct HooksGroup {
    #[serde(default)]
    matcher: String,
    #[serde(default)]
    hooks: Vec<HooksEntry>,
}
#[derive(Deserialize)]
struct HooksEntry {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    timeout: Option<u64>,
    #[serde(flatten)]
    rest: BTreeMap<String, Value>,
}

/// What to tell the user about a `Stop` or `SubagentStop` event, which Imperium runs differently
/// from Claude Code.
fn stop_notice(name: &str, origin: &str) -> Option<String> {
    match name {
        "SubagentStop" => Some(format!(
            "{origin}: SubagentStop hooks run when a subagent finishes and cannot hold it back; Claude Code sends {} that Imperium does not",
            SUBAGENT_STOP_MISSING.join(", ")
        )),
        "Stop" => Some(format!(
            "{origin}: Stop hooks run when a subagent finishes, not when the main agent does"
        )),
        _ => None,
    }
}

/// A notice for each token of a tool matcher that names a Claude Code tool Imperium lacks.
fn matcher_notices<'a>(
    matcher: &'a str,
    name: &'a str,
    origin: &'a str,
) -> impl Iterator<Item = String> + 'a {
    matcher
        .split('|')
        .map(str::trim)
        .filter(|token| UNMAPPED_CLAUDE_TOOLS.contains(token))
        .map(move |token| {
            format!(
                "{origin}: a {name} matcher names {token}, a Claude Code tool Imperium does not have, so it never matches that tool"
            )
        })
}

/// Why an entry is not taken (it is skipped, with this as the notice), or `None` when it is.
fn entry_refusal(entry: &HooksEntry, origin: &str) -> Option<String> {
    if entry.kind == "http" {
        Some(format!(
            "{origin}: HTTP hooks come only from the user's configuration"
        ))
    } else if entry.kind != "command" || entry.command.is_empty() {
        Some(format!("{origin}: only command hooks are supported"))
    } else {
        None
    }
}

/// A notice for an entry that names a shell other than bash (and so runs through the platform
/// shell anyway).
fn shell_notice(entry: &HooksEntry, origin: &str) -> Option<String> {
    entry
        .rest
        .get("shell")
        .and_then(Value::as_str)
        .filter(|shell| entry.args.is_none() && *shell != "bash")
        .map(|shell| {
            format!(
                "{origin}: the hook shell {shell} is not supported; the command runs through the platform shell"
            )
        })
}

/// Parses a Claude Code `hooks.json` (`{"hooks": {"PreToolUse": [{"matcher", "hooks": [...]}]}}`).
/// `${CLAUDE_PLUGIN_ROOT}` is replaced with `plugin_root` in the command and in each of `args`
/// (an entry with `args` starts `command` as a program with those arguments and no shell).
/// Unsupported events, entry fields, and matchers naming tools Imperium lacks are reported.
pub fn parse_hooks_json(
    text: &str,
    plugin_root: &std::path::Path,
    origin: &str,
) -> Result<(Vec<Hook>, Vec<String>), String> {
    let file: HooksFile = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let root = plugin_root.display().to_string();
    let expand = |text: &str| text.replace("${CLAUDE_PLUGIN_ROOT}", &root);
    let mut hooks = Vec::new();
    let mut skipped = Vec::new();
    let mut ignored_keys = std::collections::BTreeSet::new();
    for (name, groups) in file.hooks {
        let Some(event) = HookEvent::parse(&name) else {
            skipped.push(format!("{origin}: hook event {name} is not supported"));
            continue;
        };
        skipped.extend(stop_notice(&name, origin));
        for group in groups {
            if matches!(event, HookEvent::ToolBefore | HookEvent::ToolAfter) {
                skipped.extend(matcher_notices(&group.matcher, &name, origin));
            }
            for entry in group.hooks {
                if let Some(refusal) = entry_refusal(&entry, origin) {
                    skipped.push(refusal);
                    continue;
                }
                skipped.extend(shell_notice(&entry, origin));
                ignored_keys.extend(
                    entry
                        .rest
                        .keys()
                        .filter(|key| !KNOWN_ENTRY_KEYS.contains(&key.as_str()))
                        .cloned(),
                );
                hooks.push(Hook {
                    event,
                    matcher: group.matcher.clone(),
                    command: expand(&entry.command),
                    args: entry
                        .args
                        .map(|args| args.iter().map(|arg| expand(arg)).collect()),
                    http: None,
                    may_rewrite: false,
                    timeout: entry
                        .timeout
                        .map_or(DEFAULT_TIMEOUT, |s| Duration::from_secs(s).min(MAX_TIMEOUT)),
                    cwd: None,
                    origin: origin.to_string(),
                    plugin_env_root: None,
                });
            }
        }
    }
    skipped.extend(
        ignored_keys
            .into_iter()
            .map(|key| format!("{origin}: the hook field {key} is not supported and is ignored")),
    );
    Ok((hooks, skipped))
}
