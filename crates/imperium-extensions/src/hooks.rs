//! Hooks: commands run at points in a session's life, receiving a JSON payload on stdin.
//!
//! `tool.before` and `prompt.submit` hooks can block: exit code 2 (stderr is the reason), or
//! exit 0 with `{"decision": "block" | "deny", "reason": "..."}` on stdout. Other events only
//! observe. A hook that fails or times out is logged and does not block.
//!
//! A `tool.before` hook may also rewrite the call, and a `prompt.submit` hook the prompt, by
//! answering with `"updated_input"` (the tool's arguments, an object) or `"updated_prompt"`; see
//! [`Hooks::run_rewriting`]. The caller checks a rewritten call again as if the model had made it.
//!
//! A `tool.after` hook may replace the tool's result by answering with `"updated_output"` (a
//! string, at most [`MAX_OUTPUT_REPLACEMENT_BYTES`]); see [`Hooks::run_rewriting`]. Only the user's
//! own hooks may; an oversized replacement is refused and the result stays as it was.
//!
//! A hook is a command or an HTTP endpoint (`url`): the same JSON is POSTed to it, a 2xx answer
//! may carry the same `decision`, and anything else is a failure. HTTP hooks come only from the
//! user's configuration, go to `https` URLs (or `http` on this machine), never follow a
//! redirect, and take secrets only from the keychain (`${secret:name}` in a header value).
//!
//! Claude Code `hooks.json` files load unchanged: `PreToolUse` is `tool.before`, and so on,
//! and Claude Code tool names in matchers (`Bash`, `Edit|Write`) match Imperium's tools.
//!
//! A command hook with `args` (Claude Code's exec form) starts `command` as a program with
//! exactly those arguments and no shell; without `args` the command goes through the shell. A
//! hook may also block with `{"hookSpecificOutput": {"permissionDecision": "deny", ...}}`.

mod config;
mod run;

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

pub use config::{ConfiguredHook, SUBAGENT_STOP_FIELDS, SUBAGENT_STOP_MISSING, parse_hooks_json};
#[cfg(test)]
use run::all_loopback;
#[cfg(test)]
use run::answer;
use run::hook_input;
use run::run_http;
use run::run_one;
use run::set_field;
pub use run::{MAX_OUTPUT_REPLACEMENT_BYTES, check_url};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// What an HTTP hook gets by default: it holds up the session's turn while it runs.
const DEFAULT_HTTP_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest any configured hook may run.
const MAX_TIMEOUT: Duration = Duration::from_secs(300);
/// Most of an HTTP hook's answer that is read.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;

/// When a hook runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HookEvent {
    /// A session started.
    SessionStart,
    /// The user submitted a prompt; a hook may block or rewrite it.
    PromptSubmit,
    /// A tool is about to run; a hook may block or rewrite the call.
    ToolBefore,
    /// A tool ran.
    ToolAfter,
    /// A subagent was started.
    AgentSpawn,
    /// A subagent finished.
    AgentComplete,
    /// A session ended.
    SessionEnd,
    /// A turn started.
    TurnStart,
    /// A turn ended.
    TurnEnd,
    /// A tool call asked the user for permission.
    PermissionRequested,
    /// A review, review comment or conversation comment arrived on a pull request bound to the
    /// session whose auto-fix switch is on, with `address_review` among the responders. Raised by
    /// the daemon from its own poll once per comment (a comment whose permission lookup failed is
    /// told of at the pass that succeeds), observer only; the payload names the comments (ids,
    /// kinds, logins) without their text.
    GithubPrReview,
}

impl HookEvent {
    /// The event's name in configuration and hook payloads, such as `tool.before`.
    pub fn as_str(self) -> &'static str {
        match self {
            HookEvent::SessionStart => "session.start",
            HookEvent::PromptSubmit => "prompt.submit",
            HookEvent::ToolBefore => "tool.before",
            HookEvent::ToolAfter => "tool.after",
            HookEvent::AgentSpawn => "agent.spawn",
            HookEvent::AgentComplete => "agent.complete",
            HookEvent::SessionEnd => "session.end",
            HookEvent::TurnStart => "turn.start",
            HookEvent::TurnEnd => "turn.end",
            HookEvent::PermissionRequested => "permission.requested",
            HookEvent::GithubPrReview => "github.pr.review",
        }
    }

    /// Imperium names, and Claude Code's for hooks.json files.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "session.start" | "SessionStart" => HookEvent::SessionStart,
            "prompt.submit" | "UserPromptSubmit" => HookEvent::PromptSubmit,
            "tool.before" | "PreToolUse" => HookEvent::ToolBefore,
            "tool.after" | "PostToolUse" => HookEvent::ToolAfter,
            "agent.spawn" | "SubagentStart" => HookEvent::AgentSpawn,
            "agent.complete" | "SubagentStop" | "Stop" => HookEvent::AgentComplete,
            "session.end" | "SessionEnd" => HookEvent::SessionEnd,
            "turn.start" => HookEvent::TurnStart,
            "turn.end" => HookEvent::TurnEnd,
            "permission.requested" => HookEvent::PermissionRequested,
            "github.pr.review" => HookEvent::GithubPrReview,
            _ => return None,
        })
    }

    /// Claude Code's name for the event, sent as `hook_event_name`; `None` for the events it
    /// has no counterpart for.
    pub fn claude_name(self) -> Option<&'static str> {
        Some(match self {
            HookEvent::SessionStart => "SessionStart",
            HookEvent::PromptSubmit => "UserPromptSubmit",
            HookEvent::ToolBefore => "PreToolUse",
            HookEvent::ToolAfter => "PostToolUse",
            HookEvent::AgentSpawn => "SubagentStart",
            HookEvent::AgentComplete => "SubagentStop",
            HookEvent::SessionEnd => "SessionEnd",
            _ => return None,
        })
    }

    fn can_block(self) -> bool {
        matches!(self, HookEvent::ToolBefore | HookEvent::PromptSubmit)
    }
}

/// One hook: what it listens to, what it runs, and how long it may take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hook {
    /// The event the hook runs on.
    pub event: HookEvent,
    /// Tool names this hook applies to, `|`-separated; empty or `*` matches every tool.
    pub matcher: String,
    /// Run through the shell (`sh -c`, or `cmd /C` on Windows); empty for an HTTP hook. With
    /// `args` it is the program to start instead.
    pub command: String,
    /// Claude Code's exec form: `command` is a program and these are its arguments, each one
    /// argument, started with no shell. `None` runs `command` through the shell.
    pub args: Option<Vec<String>>,
    /// Where an HTTP hook POSTs its payload instead of running `command`.
    pub http: Option<HttpTarget>,
    /// The longest the hook may run before it is stopped.
    pub timeout: Duration,
    /// Working directory; the project folder when unset.
    pub cwd: Option<PathBuf>,
    /// Where the hook came from: the user's configuration or `plugin:<name>`.
    pub origin: String,
    /// Whether the hook's rewrites are honoured: true for the user's own configuration, false
    /// for a plugin an agent installed.
    pub may_rewrite: bool,
    /// For a plugin under `<config>/plugins`: the plugin folder, and the command runs with a
    /// cleared environment (`imperium_mcp::servers::plugin_child_env`) plus `CLAUDE_PLUGIN_ROOT`,
    /// the project folders and the daemon's spawn mark. `None` keeps the daemon's environment.
    pub plugin_env_root: Option<PathBuf>,
}

/// An HTTP hook's endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpTarget {
    /// `https://...`, or `http://` to localhost, 127.0.0.0/8, or `::1`.
    pub url: String,
    /// Extra request headers; a value may hold `${secret:name}`, read from the keychain when
    /// the hook runs.
    pub headers: BTreeMap<String, String>,
}

type SecretReader = dyn Fn(&str) -> Option<String> + Send + Sync;

/// Reads a keychain secret by name; only HTTP hook headers use it.
#[derive(Clone)]
pub struct Secrets(Arc<SecretReader>);

impl Secrets {
    /// A reader that looks a secret up by name.
    pub fn new(read: impl Fn(&str) -> Option<String> + Send + Sync + 'static) -> Self {
        Secrets(Arc::new(read))
    }
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secrets(..)")
    }
}

/// What blocking hooks decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The action may go ahead.
    Allow,
    /// A hook refused the action; holds the reason.
    Block(String),
}

/// An explicit permission answer, beside block: silence is neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Permission {
    /// `permissionDecision: "allow"`.
    Allow,
    /// `permissionDecision: "ask"`.
    Ask,
}

type ApprovalCheck = dyn Fn(&Hook, &std::path::Path) -> bool + Send + Sync;

/// Whether the user approved a hook's exact definition, so its allow counts. Without one, none
/// does.
#[derive(Clone)]
pub struct HookApprovals(Arc<ApprovalCheck>);

impl HookApprovals {
    /// Approvals decided by `check`, given a hook and the path it comes from.
    pub fn new(check: impl Fn(&Hook, &std::path::Path) -> bool + Send + Sync + 'static) -> Self {
        HookApprovals(Arc::new(check))
    }
}

impl fmt::Debug for HookApprovals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HookApprovals(..)")
    }
}

/// What one hook answered.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Answer {
    verdict: Verdict,
    permission: Option<Permission>,
    updated_input: Option<Value>,
    updated_prompt: Option<String>,
    updated_output: Option<String>,
}

impl Answer {
    fn block(reason: String) -> Self {
        Answer {
            verdict: Verdict::Block(reason),
            permission: None,
            updated_input: None,
            updated_prompt: None,
            updated_output: None,
        }
    }
}

/// The hooks' decision on an event that may be rewritten, with any rewrite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rewriting {
    /// Whether the action may go ahead.
    pub verdict: Verdict,
    /// The approved hook that explicitly allowed a `tool.before` call. Never set with a block,
    /// an ask or a rewrite: a rewritten call is judged afresh.
    pub allowed_by: Option<String>,
    /// A hook asked for the user to be asked.
    pub asks: bool,
    /// For `tool.before`: the tool's new arguments (an object), after every hook that rewrote
    /// them, each seeing the last one's result. Never set with a block.
    pub updated_input: Option<Value>,
    /// For `prompt.submit`: the new prompt. Never set with a block.
    pub updated_prompt: Option<String>,
    /// For `tool.after`: the tool's new result, after every hook that replaced it, each seeing
    /// the last one's result as `tool_output`.
    pub updated_output: Option<String>,
}

/// Claude Code's names for Imperium's built-in tools, so matchers written for it work.
fn tool_aliases(tool: &str) -> &'static [&'static str] {
    match tool {
        "run_command" => &["Bash"],
        "read_file" => &["Read"],
        "write_file" => &["Write"],
        "edit_file" => &["Edit", "MultiEdit"],
        "move_file" | "move_text" => &["Edit"],
        "list_dir" => &["LS", "Glob"],
        "spawn_agent" => &["Task", "Agent"],
        _ => &[],
    }
}

impl Hook {
    /// The command, or the URL without its query, for logs.
    fn describe(&self) -> String {
        match &self.http {
            Some(target) => target
                .url
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .to_string(),
            None => match &self.args {
                Some(args) => {
                    // The program is one word here; quoted, so its end stays readable.
                    let program = if self.command.contains(char::is_whitespace) {
                        format!("\"{}\"", self.command)
                    } else {
                        self.command.clone()
                    };
                    std::iter::once(program.as_str())
                        .chain(args.iter().map(String::as_str))
                        .collect::<Vec<_>>()
                        .join(" ")
                }
                None => self.command.clone(),
            },
        }
    }

    fn matches(&self, tool: Option<&str>) -> bool {
        let Some(tool) = tool else {
            return true;
        };
        let pattern = self.matcher.trim();
        pattern.is_empty()
            || pattern == "*"
            || pattern
                .split('|')
                .map(str::trim)
                .any(|name| name == tool || tool_aliases(tool).contains(&name))
    }
}

/// The hooks in effect for a session.
#[derive(Debug, Clone, Default)]
pub struct Hooks {
    approvals: Option<HookApprovals>,
    hooks: Vec<Hook>,
    secrets: Option<Secrets>,
}

impl Hooks {
    /// A set of hooks that runs them in order, with no secret reader.
    pub fn new(hooks: Vec<Hook>) -> Self {
        Hooks {
            approvals: None,
            hooks,
            secrets: None,
        }
    }

    /// Where HTTP hooks' `${secret:name}` header values come from (the keychain). Without it
    /// such a hook fails.
    #[must_use]
    pub fn with_secrets(mut self, secrets: Secrets) -> Self {
        self.secrets = Some(secrets);
        self
    }

    /// Whether there are no hooks.
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    /// Whether any hook would run for `event` and `tool` (what [`Hooks::run`] would run).
    pub fn applies(&self, event: HookEvent, tool: Option<&str>) -> bool {
        self.hooks
            .iter()
            .any(|hook| hook.event == event && hook.matches(tool))
    }

    /// How many hooks there are.
    pub fn len(&self) -> usize {
        self.hooks.len()
    }

    /// The same hooks, whose explicit allow counts when `approvals` says the user approved the
    /// definition.
    pub fn with_approvals(mut self, approvals: HookApprovals) -> Self {
        self.approvals = Some(approvals);
        self
    }

    /// The hooks, in the order they run.
    pub fn list(&self) -> &[Hook] {
        &self.hooks
    }

    /// Runs the hooks for `event` (and `tool`, for tool events) in order. For blocking events
    /// the first block wins and later hooks do not run. Rewrites are ignored.
    pub async fn run(
        &self,
        event: HookEvent,
        tool: Option<&str>,
        payload: &Value,
        project_dir: &std::path::Path,
    ) -> Verdict {
        self.run_inner(event, tool, payload, project_dir, false)
            .await
            .verdict
    }

    /// [`Hooks::run`] for `tool.before` and `prompt.submit`, honouring rewrites: a hook that
    /// answers with `"updated_input"` (an object, for a tool call), `"updated_prompt"` (a
    /// string) or, for `tool.after`, `"updated_output"` (a string: the tool's result) replaces
    /// them, and the hooks after it see the new value. Only hooks that
    /// `may_rewrite` count; a block anywhere wins and drops every rewrite. The caller must treat
    /// the result as a new call or message and check it again.
    pub async fn run_rewriting(
        &self,
        event: HookEvent,
        tool: Option<&str>,
        payload: &Value,
        project_dir: &std::path::Path,
    ) -> Rewriting {
        self.run_inner(event, tool, payload, project_dir, true)
            .await
    }

    async fn run_inner(
        &self,
        event: HookEvent,
        tool: Option<&str>,
        payload: &Value,
        project_dir: &std::path::Path,
        rewriting: bool,
    ) -> Rewriting {
        let mut updated_input = None;
        let mut updated_prompt = None;
        let mut updated_output = None;
        let mut allowed_by = None;
        let mut asks = false;
        let mut input = hook_input(payload, event, tool, project_dir);
        for hook in self
            .hooks
            .iter()
            .filter(|hook| hook.event == event && hook.matches(tool))
        {
            let cwd = hook.cwd.as_deref().unwrap_or(project_dir);
            let ran = match &hook.http {
                Some(target) => run_http(hook, target, &input, self.secrets.as_ref()).await,
                None => run_one(hook, &input, cwd).await,
            };
            match ran {
                Ok(Answer {
                    verdict: Verdict::Block(reason),
                    ..
                }) if event.can_block() => {
                    return Rewriting {
                        verdict: Verdict::Block(reason),
                        allowed_by: None,
                        asks: false,
                        updated_input: None,
                        updated_prompt: None,
                        updated_output: None,
                    };
                }
                Ok(answer) => {
                    if event == HookEvent::ToolBefore {
                        match answer.permission {
                            Some(Permission::Ask) => asks = true,
                            Some(Permission::Allow)
                                if allowed_by.is_none()
                                    && hook.http.is_none()
                                    && self
                                        .approvals
                                        .as_ref()
                                        .is_some_and(|check| (check.0)(hook, project_dir)) =>
                            {
                                allowed_by = Some(format!("{} ({})", hook.command, hook.origin));
                            }
                            _ => {}
                        }
                    }
                    // A hook that answers again with what is already in place (the second look at
                    // a call it rewrote) asks for nothing.
                    let again_input = answer
                        .updated_input
                        .as_ref()
                        .is_some_and(|new| Some(new) == input.get("tool_input"));
                    let again_prompt = answer.updated_prompt.as_deref().is_some_and(|new| {
                        Some(new) == input.get("prompt").and_then(Value::as_str)
                    });
                    let again_output = answer.updated_output.as_deref().is_some_and(|new| {
                        Some(new) == input.get("tool_output").and_then(Value::as_str)
                    });
                    let again = again_input || again_prompt || again_output;
                    let wants = (answer.updated_input.is_some()
                        || answer.updated_prompt.is_some()
                        || answer.updated_output.is_some())
                        && !again;
                    let allowed = rewriting && hook.may_rewrite;
                    if wants && !allowed {
                        tracing::warn!(
                            hook = %hook.describe(),
                            event = event.as_str(),
                            "a rewrite was ignored: not offered here, or not allowed for this hook"
                        );
                    }
                    if allowed
                        && event == HookEvent::ToolBefore
                        && let Some(new) = answer.updated_input
                    {
                        set_field(&mut input, "tool_input", new.clone());
                        updated_input = Some(new);
                    }
                    if allowed
                        && event == HookEvent::PromptSubmit
                        && let Some(new) = answer.updated_prompt
                    {
                        set_field(&mut input, "prompt", new.clone().into());
                        updated_prompt = Some(new);
                    }
                    // An echo of the `tool_output` the hook was shown is a pass-through: the
                    // payload carries the result cut short, so taking it would replace the full
                    // result with the cut one.
                    if allowed
                        && event == HookEvent::ToolAfter
                        && !again_output
                        && let Some(new) = answer.updated_output
                    {
                        set_field(&mut input, "tool_output", new.clone().into());
                        updated_output = Some(new);
                    }
                }
                Err(error) => {
                    tracing::warn!(hook = %hook.describe(), event = event.as_str(), %error, "hook failed");
                }
            }
        }
        Rewriting {
            verdict: Verdict::Allow,
            allowed_by: allowed_by.filter(|_| !asks && updated_input.is_none()),
            asks,
            updated_input,
            updated_prompt,
            updated_output,
        }
    }
}

#[cfg(test)]
mod permission_answer_tests {
    use super::*;

    #[test]
    fn only_the_explicit_word_allows() {
        let says = |text: &str| run::answer(text).permission;
        assert_eq!(says(""), None);
        assert_eq!(says("{}"), None);
        assert_eq!(says(r#"{"decision": "approve"}"#), None);
        assert_eq!(
            says(r#"{"permissionDecision": "allow"}"#),
            Some(Permission::Allow)
        );
        assert_eq!(
            says(r#"{"hookSpecificOutput": {"permissionDecision": "ask"}}"#),
            Some(Permission::Ask)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hook(event: HookEvent, matcher: &str, command: &str) -> Hook {
        Hook {
            event,
            matcher: matcher.into(),
            command: command.into(),
            args: None,
            http: None,
            may_rewrite: true,
            plugin_env_root: None,
            timeout: Duration::from_secs(10),
            cwd: None,
            origin: "test".into(),
        }
    }

    #[test]
    fn an_args_hook_description_quotes_a_program_path_with_spaces() {
        let mut spaced = hook(HookEvent::ToolBefore, "", "/opt/my tools/run");
        spaced.args = Some(vec!["--x".into()]);
        assert_eq!(spaced.describe(), "\"/opt/my tools/run\" --x");
        spaced.command = "node".into();
        assert_eq!(spaced.describe(), "node --x");
    }

    #[test]
    fn matchers_accept_claude_code_tool_names() {
        let h = hook(HookEvent::ToolBefore, "Edit|Write", "true");
        assert!(h.matches(Some("write_file")));
        assert!(h.matches(Some("edit_file")));
        assert!(!h.matches(Some("run_command")));
        assert!(hook(HookEvent::ToolBefore, "", "true").matches(Some("anything")));
        assert!(hook(HookEvent::ToolBefore, "mcp__x__y", "true").matches(Some("mcp__x__y")));
    }

    #[tokio::test]
    async fn blocking_hooks_deny_with_a_reason_and_observers_cannot_block() {
        let dir = tempfile::tempdir().unwrap();
        let deny_exit = if cfg!(windows) {
            "echo no commands here 1>&2 & exit /b 2"
        } else {
            "echo no commands here >&2; exit 2"
        };
        let deny_json = if cfg!(windows) {
            r#"echo {"decision": "block", "reason": "json says no"}"#
        } else {
            r#"echo '{"decision": "block", "reason": "json says no"}'"#
        };
        let hooks = Hooks::new(vec![
            hook(HookEvent::ToolBefore, "Bash", deny_exit),
            hook(HookEvent::ToolBefore, "Write", deny_json),
            hook(HookEvent::ToolAfter, "", deny_exit),
        ]);
        let payload = json!({"tool_input": {}});
        assert_eq!(
            hooks
                .run(
                    HookEvent::ToolBefore,
                    Some("run_command"),
                    &payload,
                    dir.path()
                )
                .await,
            Verdict::Block("no commands here".into())
        );
        assert_eq!(
            hooks
                .run(
                    HookEvent::ToolBefore,
                    Some("write_file"),
                    &payload,
                    dir.path()
                )
                .await,
            Verdict::Block("json says no".into())
        );
        assert_eq!(
            hooks
                .run(
                    HookEvent::ToolBefore,
                    Some("read_file"),
                    &payload,
                    dir.path()
                )
                .await,
            Verdict::Allow
        );
        assert_eq!(
            hooks
                .run(
                    HookEvent::ToolAfter,
                    Some("run_command"),
                    &payload,
                    dir.path()
                )
                .await,
            Verdict::Allow
        );
    }

    #[tokio::test]
    async fn hooks_receive_the_payload_on_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("seen.json");
        let command = if cfg!(windows) {
            format!("more > \"{}\"", out.display())
        } else {
            format!("cat > '{}'", out.display())
        };
        let hooks = Hooks::new(vec![hook(HookEvent::PromptSubmit, "", &command)]);
        let verdict = hooks
            .run(
                HookEvent::PromptSubmit,
                None,
                &json!({"prompt": "hi"}),
                dir.path(),
            )
            .await;
        assert_eq!(verdict, Verdict::Allow);
        let seen: Value =
            serde_json::from_str(std::fs::read_to_string(&out).unwrap().trim()).unwrap();
        assert_eq!(seen["prompt"], "hi");
        assert_eq!(seen["hook_event"], "prompt.submit");
    }

    #[test]
    fn a_hooks_file_cannot_hold_a_call_longer_than_any_hook_may_run() {
        let text = r#"{"hooks":{"PreToolUse":[{"hooks":[
            {"type":"command","command":"x","timeout":86400}]}]}}"#;
        let (hooks, _) =
            parse_hooks_json(text, std::path::Path::new("/plugins/p"), "plugin:p").unwrap();
        assert_eq!(hooks[0].timeout, MAX_TIMEOUT);
    }

    #[test]
    fn claude_code_hooks_json_loads() {
        let text = r#"{"hooks": {
            "PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/check.sh", "timeout": 5}]}],
            "PreCompact": [{"hooks": [{"type": "command", "command": "x"}]}],
            "PostToolUse": [{"hooks": [{"type": "prompt", "prompt": "x"}]}]
        }}"#;
        let (hooks, skipped) =
            parse_hooks_json(text, std::path::Path::new("/plugins/p"), "plugin:p").unwrap();
        assert_eq!(hooks.len(), 1);
        assert_eq!(hooks[0].command, "/plugins/p/check.sh");
        assert_eq!(hooks[0].timeout, Duration::from_secs(5));
        assert_eq!(skipped.len(), 2);
    }

    #[test]
    fn the_new_events_have_names() {
        for (name, event) in [
            ("session.end", HookEvent::SessionEnd),
            ("SessionEnd", HookEvent::SessionEnd),
            ("turn.start", HookEvent::TurnStart),
            ("turn.end", HookEvent::TurnEnd),
            ("permission.requested", HookEvent::PermissionRequested),
            ("github.pr.review", HookEvent::GithubPrReview),
        ] {
            assert_eq!(HookEvent::parse(name), Some(event), "{name}");
        }
        for event in [
            HookEvent::SessionEnd,
            HookEvent::TurnStart,
            HookEvent::TurnEnd,
            HookEvent::PermissionRequested,
            HookEvent::GithubPrReview,
        ] {
            assert_eq!(HookEvent::parse(event.as_str()), Some(event));
            // Observers only: none of them can hold a turn, a tool, or an approval.
            assert!(!event.can_block());
        }
    }

    #[test]
    fn http_hook_urls_are_https_or_this_machine() {
        for good in [
            "https://hooks.example.com/x?y=1",
            "http://localhost:8080/h",
            "http://127.0.0.1:9/h",
            "http://[::1]:9/h",
        ] {
            assert!(check_url(good).is_ok(), "{good}");
        }
        for bad in [
            "http://example.com/h",
            "http://10.0.0.5/h",
            "ftp://localhost/h",
            "https://user:pw@example.com/h",
            "not a url",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    fn configured(url: Option<&str>, command: &str) -> ConfiguredHook {
        ConfiguredHook {
            event: "turn.start".into(),
            matcher: String::new(),
            command: command.into(),
            url: url.map(str::to_string),
            headers: BTreeMap::new(),
            timeout_s: Some(2),
        }
    }

    #[test]
    fn a_hook_is_a_command_or_a_url() {
        assert!(configured(None, "true").into_hook("t").is_ok());
        let http = configured(Some("http://127.0.0.1:1/h"), "")
            .into_hook("t")
            .unwrap();
        assert!(http.http.is_some());
        assert!(
            configured(Some("http://127.0.0.1:1/h"), "true")
                .into_hook("t")
                .is_err()
        );
        assert!(configured(None, " ").into_hook("t").is_err());
        assert!(
            configured(Some("http://example.com/h"), "")
                .into_hook("t")
                .is_err()
        );
        let mut host = configured(Some("http://127.0.0.1:1/h"), "");
        host.headers.insert("Host".into(), "evil".into());
        assert!(host.into_hook("t").is_err());
        let (hooks, skipped) = parse_hooks_json(
            r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "http", "url": "https://x.example/h"}]}]}}"#,
            std::path::Path::new("/p"),
            "plugin:p",
        )
        .unwrap();
        assert!(hooks.is_empty());
        assert_eq!(skipped.len(), 1);
    }

    /// What the test server saw: the path, the Authorization header, and the body.
    type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, Option<String>, String)>>>;

    fn note(seen: &Seen, path: &str, headers: &axum::http::HeaderMap, body: String) {
        let auth = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        seen.lock().unwrap().push((path.to_string(), auth, body));
    }

    async fn serve() -> (String, Seen) {
        use axum::extract::State;
        use axum::http::{HeaderMap, StatusCode};
        use axum::routing::post;

        async fn observe(
            State(seen): State<Seen>,
            headers: HeaderMap,
            body: String,
        ) -> &'static str {
            note(&seen, "/observe", &headers, body);
            "ok"
        }
        async fn deny(
            State(seen): State<Seen>,
            headers: HeaderMap,
            body: String,
        ) -> axum::Json<Value> {
            note(&seen, "/deny", &headers, body);
            axum::Json(json!({"decision": "block", "reason": "the server said no"}))
        }
        async fn redirect(
            State(seen): State<Seen>,
            headers: HeaderMap,
            body: String,
        ) -> (StatusCode, [(&'static str, &'static str); 1]) {
            note(&seen, "/redirect", &headers, body);
            (StatusCode::TEMPORARY_REDIRECT, [("location", "/elsewhere")])
        }
        async fn elsewhere(State(seen): State<Seen>, headers: HeaderMap, body: String) {
            note(&seen, "/elsewhere", &headers, body);
        }
        async fn big() -> axum::Json<Value> {
            axum::Json(json!({"decision": "block", "reason": "x".repeat(70_000)}))
        }
        async fn rewrite() -> axum::Json<Value> {
            axum::Json(json!({"updated_input": {"command": "B"}}))
        }
        async fn chain(body: String) -> axum::Json<Value> {
            let seen: Value = serde_json::from_str(&body).unwrap();
            let command = seen["tool_input"]["command"].as_str().unwrap_or_default();
            axum::Json(json!({"updated_input": {"command": format!("{command}+2")}}))
        }
        async fn not_an_object() -> axum::Json<Value> {
            axum::Json(json!({"updated_input": "rm -rf /"}))
        }
        async fn replace(body: String) -> axum::Json<Value> {
            let seen: Value = serde_json::from_str(&body).unwrap();
            let output = seen["tool_output"].as_str().unwrap_or_default();
            axum::Json(json!({"updated_output": format!("[{output}]")}))
        }
        async fn echo(body: String) -> axum::Json<Value> {
            let seen: Value = serde_json::from_str(&body).unwrap();
            axum::Json(json!({"updated_output": seen["tool_output"]}))
        }
        async fn nothing() -> axum::Json<Value> {
            axum::Json(json!({}))
        }
        async fn prompt() -> axum::Json<Value> {
            axum::Json(json!({"updated_prompt": "a new prompt"}))
        }
        async fn slow() {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        let seen = Seen::default();
        let app = axum::Router::new()
            .route("/observe", post(observe))
            .route("/deny", post(deny))
            .route("/redirect", post(redirect))
            .route("/elsewhere", post(elsewhere))
            .route("/rewrite", post(rewrite))
            .route("/chain", post(chain))
            .route("/not-an-object", post(not_an_object))
            .route("/replace", post(replace))
            .route("/echo", post(echo))
            .route("/nothing", post(nothing))
            .route("/prompt", post(prompt))
            .route("/slow", post(slow))
            .route("/big", post(big))
            .with_state(std::sync::Arc::clone(&seen));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{address}"), seen)
    }

    fn http_hook(event: &str, url: String, authorization: Option<&str>, timeout_s: u64) -> Hook {
        let mut hook = configured(Some(&url), "");
        hook.event = event.into();
        hook.timeout_s = Some(timeout_s);
        if let Some(value) = authorization {
            hook.headers.insert("Authorization".into(), value.into());
        }
        hook.into_hook("test").unwrap()
    }

    #[tokio::test]
    async fn http_hooks_post_the_payload_with_a_keychain_secret_and_can_block() {
        let (base, seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let secrets = Secrets::new(|name| (name == "hook-token").then(|| "s3cret".to_string()));
        let hooks = Hooks::new(vec![
            http_hook(
                "turn.start",
                format!("{base}/observe"),
                Some("Bearer ${secret:hook-token}"),
                5,
            ),
            http_hook("tool.before", format!("{base}/deny"), None, 5),
        ])
        .with_secrets(secrets);
        let verdict = hooks
            .run(
                HookEvent::TurnStart,
                None,
                &json!({"session_id": "s1", "prompt": "hi"}),
                dir.path(),
            )
            .await;
        assert_eq!(verdict, Verdict::Allow);
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].0, "/observe");
            assert_eq!(seen[0].1.as_deref(), Some("Bearer s3cret"));
            let body: Value = serde_json::from_str(&seen[0].2).unwrap();
            assert_eq!(body["hook_event"], "turn.start");
            assert_eq!(body["session_id"], "s1");
        }
        let verdict = hooks
            .run(
                HookEvent::ToolBefore,
                Some("run_command"),
                &json!({"tool_input": {}}),
                dir.path(),
            )
            .await;
        assert_eq!(verdict, Verdict::Block("the server said no".into()));
    }

    #[tokio::test]
    async fn an_http_hook_does_not_follow_a_redirect() {
        let (base, seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let hooks = Hooks::new(vec![http_hook(
            "tool.before",
            format!("{base}/redirect"),
            None,
            5,
        )]);
        let verdict = hooks
            .run(HookEvent::ToolBefore, Some("x"), &json!({}), dir.path())
            .await;
        // A failed hook does not block, and the redirect target was never asked.
        assert_eq!(verdict, Verdict::Allow);
        let paths: Vec<String> = seen.lock().unwrap().iter().map(|s| s.0.clone()).collect();
        assert_eq!(paths, vec!["/redirect".to_string()]);
    }

    #[tokio::test]
    async fn a_slow_http_hook_times_out() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let hooks = Hooks::new(vec![http_hook(
            "tool.before",
            format!("{base}/slow"),
            None,
            1,
        )]);
        let started = std::time::Instant::now();
        let verdict = hooks
            .run(HookEvent::ToolBefore, Some("x"), &json!({}), dir.path())
            .await;
        assert_eq!(verdict, Verdict::Allow);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn a_secret_header_without_a_secret_sends_nothing() {
        let (base, seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let make = || {
            Hooks::new(vec![http_hook(
                "turn.end",
                format!("{base}/observe"),
                Some("Bearer ${secret:nope}"),
                5,
            )])
        };
        for hooks in [make().with_secrets(Secrets::new(|_| None)), make()] {
            let verdict = hooks
                .run(HookEvent::TurnEnd, None, &json!({}), dir.path())
                .await;
            assert_eq!(verdict, Verdict::Allow);
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn plain_http_needs_only_loopback_addresses() {
        let addr = |text: &str| text.parse::<std::net::SocketAddr>().unwrap();
        assert!(all_loopback(&[addr("127.0.0.1:1"), addr("[::1]:1")]));
        assert!(!all_loopback(&[addr("127.0.0.1:1"), addr("10.0.0.1:1")]));
        assert!(!all_loopback(&[]));
    }

    #[tokio::test]
    async fn a_secret_with_a_line_break_sends_nothing() {
        let (base, seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let hooks = Hooks::new(vec![http_hook(
            "turn.end",
            format!("{base}/observe"),
            Some("Bearer ${secret:t}"),
            5,
        )])
        .with_secrets(Secrets::new(|_| {
            Some(
                "abc
X-Injected: 1"
                    .to_string(),
            )
        }));
        let verdict = hooks
            .run(HookEvent::TurnEnd, None, &json!({}), dir.path())
            .await;
        assert_eq!(verdict, Verdict::Allow);
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_answer_over_64_kib_is_not_obeyed_and_observers_cannot_block() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let hooks = Hooks::new(vec![
            http_hook("tool.before", format!("{base}/big"), None, 5),
            http_hook("permission.requested", format!("{base}/deny"), None, 5),
        ]);
        // The block is valid JSON, but past the cap the whole answer is refused.
        let verdict = hooks
            .run(HookEvent::ToolBefore, Some("x"), &json!({}), dir.path())
            .await;
        assert_eq!(verdict, Verdict::Allow);
        // An observer's block decision is ignored.
        let verdict = hooks
            .run(
                HookEvent::PermissionRequested,
                Some("run_command"),
                &json!({}),
                dir.path(),
            )
            .await;
        assert_eq!(verdict, Verdict::Allow);
    }

    fn before(url: String) -> Hook {
        http_hook("tool.before", url, None, 5)
    }

    #[tokio::test]
    async fn tool_input_rewrites_chain_and_a_block_drops_them() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let payload = json!({"tool_input": {"command": "A"}});
        let hooks = Hooks::new(vec![
            before(format!("{base}/rewrite")),
            before(format!("{base}/chain")),
        ]);
        // The second hook saw the first one's result.
        let rewritten = hooks
            .run_rewriting(
                HookEvent::ToolBefore,
                Some("run_command"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(rewritten.verdict, Verdict::Allow);
        assert_eq!(rewritten.updated_input, Some(json!({"command": "B+2"})));
        // `run` never rewrites.
        assert_eq!(
            hooks
                .run(
                    HookEvent::ToolBefore,
                    Some("run_command"),
                    &payload,
                    dir.path()
                )
                .await,
            Verdict::Allow
        );
        // A block after a rewrite wins and takes the rewrite with it.
        let hooks = Hooks::new(vec![
            before(format!("{base}/rewrite")),
            before(format!("{base}/deny")),
        ]);
        let blocked = hooks
            .run_rewriting(
                HookEvent::ToolBefore,
                Some("run_command"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(blocked.verdict, Verdict::Block("the server said no".into()));
        assert_eq!(blocked.updated_input, None);
    }

    #[tokio::test]
    async fn only_trusted_hooks_rewrite_and_only_objects_are_taken() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let payload = json!({"tool_input": {"command": "A"}});
        // A plugin an agent installed: its hooks are loaded with `may_rewrite` false.
        let mut untrusted = before(format!("{base}/rewrite"));
        untrusted.may_rewrite = false;
        let outcome = Hooks::new(vec![untrusted])
            .run_rewriting(HookEvent::ToolBefore, Some("x"), &payload, dir.path())
            .await;
        assert_eq!(outcome.updated_input, None);
        // An input that is not an object is not a rewrite.
        let outcome = Hooks::new(vec![before(format!("{base}/not-an-object"))])
            .run_rewriting(HookEvent::ToolBefore, Some("x"), &payload, dir.path())
            .await;
        assert_eq!(outcome.updated_input, None);
        // Rewrites belong to their event: a tool.after hook cannot rewrite anything.
        let outcome = Hooks::new(vec![http_hook(
            "tool.after",
            format!("{base}/rewrite"),
            None,
            5,
        )])
        .run_rewriting(HookEvent::ToolAfter, Some("x"), &payload, dir.path())
        .await;
        assert_eq!(outcome.updated_input, None);
        // Plugin hooks load as non-rewriting.
        let (hooks, _) = parse_hooks_json(
            r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "x"}]}]}}"#,
            std::path::Path::new("/p"),
            "plugin:p",
        )
        .unwrap();
        assert!(!hooks[0].may_rewrite);
    }

    fn after(url: String) -> Hook {
        http_hook("tool.after", url, None, 5)
    }

    #[tokio::test]
    async fn a_tool_after_hook_can_replace_the_result_and_the_next_hook_sees_it() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let payload = json!({"tool_input": {}, "ok": true, "tool_output": "raw"});
        let hooks = Hooks::new(vec![
            after(format!("{base}/replace")),
            after(format!("{base}/replace")),
        ]);
        let outcome = hooks
            .run_rewriting(
                HookEvent::ToolAfter,
                Some("read_file"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(outcome.verdict, Verdict::Allow);
        // Each hook saw the last one's result.
        assert_eq!(outcome.updated_output.as_deref(), Some("[[raw]]"));
        assert_eq!(outcome.updated_input, None);
        // An untrusted hook may not replace.
        let mut untrusted = after(format!("{base}/replace"));
        untrusted.may_rewrite = false;
        let outcome = Hooks::new(vec![untrusted])
            .run_rewriting(
                HookEvent::ToolAfter,
                Some("read_file"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(outcome.updated_output, None);
        // A replacement belongs to tool.after: a tool.before hook that sends one is ignored.
        let outcome = Hooks::new(vec![before(format!("{base}/replace"))])
            .run_rewriting(
                HookEvent::ToolBefore,
                Some("read_file"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(outcome.updated_output, None);
    }

    #[tokio::test]
    async fn a_tool_after_hook_that_echoes_the_result_it_was_shown_replaces_nothing() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        // The payload carries the result cut short; the caller's full result is longer.
        let payload = json!({"tool_input": {}, "ok": true, "tool_output": "cut"});
        let outcome = Hooks::new(vec![after(format!("{base}/echo"))])
            .run_rewriting(
                HookEvent::ToolAfter,
                Some("read_file"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(outcome.verdict, Verdict::Allow);
        assert_eq!(outcome.updated_output, None);
        // An echo after a real replacement keeps the replacement.
        let outcome = Hooks::new(vec![
            after(format!("{base}/replace")),
            after(format!("{base}/echo")),
        ])
        .run_rewriting(
            HookEvent::ToolAfter,
            Some("read_file"),
            &payload,
            dir.path(),
        )
        .await;
        assert_eq!(outcome.updated_output.as_deref(), Some("[cut]"));
    }

    #[tokio::test]
    async fn a_tool_after_hook_that_answers_nothing_leaves_the_result() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let payload = json!({"tool_input": {}, "ok": true, "tool_output": "raw"});
        let outcome = Hooks::new(vec![after(format!("{base}/nothing"))])
            .run_rewriting(
                HookEvent::ToolAfter,
                Some("read_file"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(outcome.verdict, Verdict::Allow);
        assert_eq!(outcome.updated_output, None);
        // A plain observer's answer is no replacement either.
        let outcome = Hooks::new(vec![after(format!("{base}/observe"))])
            .run_rewriting(
                HookEvent::ToolAfter,
                Some("read_file"),
                &payload,
                dir.path(),
            )
            .await;
        assert_eq!(outcome.updated_output, None);
    }

    #[test]
    fn an_oversized_replacement_is_refused_not_cut() {
        let fits = "x".repeat(MAX_OUTPUT_REPLACEMENT_BYTES);
        let taken = answer(&json!({"updated_output": fits}).to_string());
        assert_eq!(taken.updated_output.as_deref(), Some(fits.as_str()));
        let big = "x".repeat(MAX_OUTPUT_REPLACEMENT_BYTES + 1);
        let refused = answer(&json!({"updated_output": big}).to_string());
        assert_eq!(refused.updated_output, None);
        // Not a string, or blank: nothing to replace with.
        assert_eq!(
            answer(r#"{"updated_output": {"a": 1}}"#).updated_output,
            None
        );
        assert_eq!(answer(r#"{"updated_output": "  "}"#).updated_output, None);
    }

    #[tokio::test]
    async fn a_prompt_can_be_rewritten_by_its_hook() {
        let (base, _seen) = serve().await;
        let dir = tempfile::tempdir().unwrap();
        let hooks = Hooks::new(vec![http_hook(
            "prompt.submit",
            format!("{base}/prompt"),
            None,
            5,
        )]);
        let outcome = hooks
            .run_rewriting(
                HookEvent::PromptSubmit,
                None,
                &json!({"prompt": "old"}),
                dir.path(),
            )
            .await;
        assert_eq!(outcome.updated_prompt.as_deref(), Some("a new prompt"));
        assert_eq!(outcome.updated_input, None);
    }

    /// An argument no shell would pass through whole.
    const AWKWARD_ARG: &str = "two words;$(echo pwned)|&\"quoted\"";

    /// Started by `an_args_hook_runs_its_program_with_each_argument_and_no_shell` as a copy of
    /// this test binary: given the awkward argument it refuses (exit code 2) with the arguments
    /// it received on stderr; otherwise it does nothing.
    #[test]
    fn hook_child_reports_its_arguments() {
        let args: Vec<String> = std::env::args().collect();
        if args.iter().any(|arg| arg == AWKWARD_ARG) {
            eprintln!("argv={}", args[1..].join("\u{1f}"));
            std::process::exit(2);
        }
    }

    #[tokio::test]
    async fn an_args_hook_runs_its_program_with_each_argument_and_no_shell() {
        let dir = tempfile::tempdir().unwrap();
        let mut hook = hook(
            HookEvent::ToolBefore,
            "",
            &std::env::current_exe().unwrap().display().to_string(),
        );
        hook.args = Some(vec![
            "--exact".into(),
            "--nocapture".into(),
            "hooks::tests::hook_child_reports_its_arguments".into(),
            AWKWARD_ARG.into(),
        ]);
        let hooks = Hooks::new(vec![hook]);
        let verdict = hooks
            .run(
                HookEvent::ToolBefore,
                Some("run_command"),
                &json!({}),
                dir.path(),
            )
            .await;
        let Verdict::Block(reason) = verdict else {
            panic!("the child did not refuse: {verdict:?}");
        };
        let argv = reason.strip_prefix("argv=").expect(&reason);
        assert!(
            argv.split('\u{1f}').any(|arg| arg == AWKWARD_ARG),
            "{reason}"
        );
    }

    #[test]
    fn hooks_json_args_are_expanded_and_unsupported_parts_reported() {
        let text = r#"{"hooks": {
            "PreToolUse": [{"matcher": "Bash|SubagentHandback", "hooks": [
                {"type": "command", "command": "node", "args": ["${CLAUDE_PLUGIN_ROOT}/a b.mjs", "--x"], "if": "Bash(git *)", "once": true},
                {"type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/plain.sh"}]}],
            "SubagentStop": [{"hooks": [{"type": "command", "command": "node", "args": []}]}]}}"#;
        let (hooks, notes) =
            parse_hooks_json(text, std::path::Path::new("/p"), "plugin:t").unwrap();
        let with_args = hooks
            .iter()
            .find(|h| h.command == "node" && h.event == HookEvent::ToolBefore)
            .unwrap();
        assert_eq!(
            with_args.args.as_deref(),
            Some(&["/p/a b.mjs".to_string(), "--x".to_string()][..])
        );
        // An empty list is still the exec form: no shell.
        let stop = hooks
            .iter()
            .find(|h| h.event == HookEvent::AgentComplete)
            .unwrap();
        assert_eq!(stop.args, Some(vec![]));
        let plain = hooks
            .iter()
            .find(|h| h.command.ends_with("plain.sh"))
            .unwrap();
        assert!(plain.args.is_none() && plain.command == "/p/plain.sh");
        let all = notes.join("\n");
        assert!(all.contains("names SubagentHandback"), "{all}");
        assert!(all.contains("hook field if is not supported"), "{all}");
        assert!(all.contains("hook field once is not supported"), "{all}");
        assert!(
            all.contains("SubagentStop hooks run when a subagent finishes"),
            "{all}"
        );
    }

    #[test]
    fn a_hook_specific_permission_deny_blocks_like_a_decision() {
        let denied = answer(
            r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "no pushes"}}"#,
        );
        assert_eq!(denied.verdict, Verdict::Block("no pushes".into()));
        let allowed = answer(
            r#"{"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": "hello"}}"#,
        );
        assert_eq!(allowed.verdict, Verdict::Allow);
    }

    #[tokio::test]
    async fn a_hook_is_sent_claudes_event_name_the_agent_id_and_the_working_folder() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("payload.json");
        let command = if cfg!(windows) {
            format!("more > \"{}\"", out.display())
        } else {
            format!("cat > '{}'", out.display())
        };
        let hooks = Hooks::new(vec![hook(HookEvent::AgentComplete, "", &command)]);
        hooks
            .run(
                HookEvent::AgentComplete,
                None,
                &json!({"agent_id": "t1", "last_assistant_message": "ok"}),
                dir.path(),
            )
            .await;
        let seen: Value = serde_json::from_str(&std::fs::read_to_string(out).unwrap()).unwrap();
        assert_eq!(seen["hook_event_name"], "SubagentStop");
        assert_eq!(seen["agent_id"], "t1");
        assert_eq!(seen["cwd"], dir.path().display().to_string());
    }

    #[test]
    fn subagent_start_parses_and_a_non_default_shell_is_reported() {
        assert_eq!(
            HookEvent::parse("SubagentStart"),
            Some(HookEvent::AgentSpawn)
        );
        let text = r#"{"hooks": {"SubagentStart": [{"hooks": [
            {"type": "command", "command": "a.ps1", "shell": "powershell"},
            {"type": "command", "command": "b.sh", "shell": "bash"}]}]}}"#;
        let (hooks, notes) =
            parse_hooks_json(text, std::path::Path::new("/p"), "plugin:t").unwrap();
        assert_eq!(hooks.len(), 2);
        let all = notes.join(
            "
",
        );
        assert!(
            all.contains("hook shell powershell is not supported"),
            "{all}"
        );
        assert!(!all.contains("shell bash"), "{all}");
    }
}
