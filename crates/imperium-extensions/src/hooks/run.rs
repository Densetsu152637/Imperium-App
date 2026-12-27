//! Running one hook: the payload it is sent, a command or HTTP call, and reading what it answers.

use super::{
    Answer, Hook, HookEvent, HttpTarget, MAX_RESPONSE_BYTES, Permission, Secrets, Verdict,
};
use serde_json::Value;

/// The JSON a hook is shown: `payload` with the event, the working folder and the tool added.
pub(super) fn hook_input(
    payload: &Value,
    event: HookEvent,
    tool: Option<&str>,
    project_dir: &std::path::Path,
) -> Value {
    let mut input = payload.clone();
    if let Some(object) = input.as_object_mut() {
        object.insert("hook_event".into(), event.as_str().into());
        if let Some(name) = event.claude_name() {
            object.insert("hook_event_name".into(), name.into());
        }
        object
            .entry("cwd")
            .or_insert_with(|| project_dir.display().to_string().into());
        if let Some(tool) = tool {
            object.insert("tool_name".into(), tool.into());
        }
    }
    input
}

/// Sets `key` in a hook's input when that input is a JSON object.
pub(super) fn set_field(input: &mut Value, key: &str, value: Value) {
    if let Some(object) = input.as_object_mut() {
        object.insert(key.into(), value);
    }
}

pub(super) async fn run_one(
    hook: &Hook,
    input: &Value,
    cwd: &std::path::Path,
) -> Result<Answer, String> {
    let mut command = match &hook.args {
        Some(args) => imperium_tools::program(&hook.command, args),
        None => imperium_tools::shell(&hook.command),
    };
    if let Some(root) = &hook.plugin_env_root {
        // `env_clear` also drops the spawn mark `shell` set: it comes back with the allowlist.
        command
            .env_clear()
            .envs(imperium_mcp::servers::plugin_child_env())
            .env("CLAUDE_PLUGIN_ROOT", root);
    }
    // A hook does not inherit the GitHub CLI's login.
    for name in ["GH_TOKEN", "GITHUB_TOKEN", "GH_CONFIG_DIR"] {
        command.env_remove(name);
    }
    command
        .current_dir(cwd)
        .env("IMPERIUM_PROJECT_DIR", cwd)
        .env("CLAUDE_PROJECT_DIR", cwd);
    // A hook runs in a unit of its own (the `hook` class) when the daemon has caps: its whole
    // tree is held to them and stopped with it, at the timeout too. A cap that stops it is a
    // failure like any other, with the limit in the reason.
    let scope = imperium_tools::CapScope::default();
    let label = hook.describe();
    let spec = imperium_tools::RunSpec::new(imperium_tools::CapClass::Hook, &label, &scope, None)
        .with_clean_env(hook.plugin_env_root.is_some());
    let output = imperium_tools::run_capped(
        command,
        spec,
        Some(input.to_string().as_bytes()),
        hook.timeout,
    )
    .await
    .map_err(|error| match error {
        imperium_tools::ToolError::Timeout(_) => {
            format!("timed out after {} s", hook.timeout.as_secs())
        }
        other => other.to_string(),
    })?;
    if let Some(limited) = &output.limited {
        return Err(format!("stopped: {limited}"));
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    match output.code {
        Some(0) => Ok(answer(&String::from_utf8_lossy(&output.stdout))),
        Some(2) => Ok(Answer::block(if stderr.is_empty() {
            "blocked by a hook".into()
        } else {
            stderr
        })),
        code => Err(format!("exited with {code:?}: {stderr}")),
    }
}

/// Largest rewritten tool input or prompt that is taken.
const MAX_REWRITE_BYTES: usize = 1024 * 1024;

/// Largest replacement result a `tool.after` hook may give. A longer one is refused (the result
/// stays as the tool returned it), not cut: a hook that wants less must send less.
pub const MAX_OUTPUT_REPLACEMENT_BYTES: usize = 64 * 1024;

/// A hook's answer: `{"decision": "block" | "deny", "reason": "..."}` blocks; anything else
/// allows, and may carry `"updated_input"` (an object), `"updated_prompt"` (a string) or
/// `"updated_output"` (a string, at most [`MAX_OUTPUT_REPLACEMENT_BYTES`]), which a block never
/// does.
pub(super) fn answer(text: &str) -> Answer {
    let decision: Option<Value> = serde_json::from_str(text.trim()).ok();
    let blocked = decision
        .as_ref()
        .and_then(|d| d.get("decision"))
        .and_then(Value::as_str)
        .is_some_and(|d| d == "block" || d == "deny");
    if blocked {
        let reason = decision
            .as_ref()
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("blocked by a hook");
        return Answer::block(reason.to_string());
    }
    if decision
        .as_ref()
        .and_then(|d| d.get("continue"))
        .and_then(Value::as_bool)
        == Some(false)
    {
        tracing::warn!("a hook answered continue: false, which is not supported and is ignored");
    }
    // Claude Code's `hookSpecificOutput`: a `permissionDecision` of `deny` blocks the call.
    // `additionalContext`, and `ask` or `defer`, have no counterpart here and are only logged.
    if let Some(specific) = decision.as_ref().and_then(|d| d.get("hookSpecificOutput")) {
        match specific.get("permissionDecision").and_then(Value::as_str) {
            Some("deny") => {
                let reason = specific
                    .get("permissionDecisionReason")
                    .and_then(Value::as_str)
                    .unwrap_or("blocked by a hook");
                return Answer::block(reason.to_string());
            }
            Some(other @ "defer") => {
                tracing::warn!(
                    decision = other,
                    "a hook answered permissionDecision {other}, which is not supported; the call goes on under Imperium's own permission rules"
                );
            }
            _ => {}
        }
        if specific.get("additionalContext").is_some() {
            tracing::warn!(
                "a hook answered hookSpecificOutput.additionalContext, which is not supported; the text is not added to the conversation"
            );
        }
    }
    // Only the explicit word counts; `ask` wins over `allow`.
    let words: Vec<&str> = decision
        .iter()
        .flat_map(|d| [Some(d), d.get("hookSpecificOutput")])
        .flatten()
        .filter_map(|d| d.get("permissionDecision").and_then(Value::as_str))
        .collect();
    let permission = if words.contains(&"ask") {
        Some(Permission::Ask)
    } else {
        words.contains(&"allow").then_some(Permission::Allow)
    };
    let updated_input = decision
        .as_ref()
        .and_then(|d| d.get("updated_input"))
        .filter(|input| input.is_object() && input.to_string().len() <= MAX_REWRITE_BYTES)
        .cloned();
    let updated_prompt = decision
        .as_ref()
        .and_then(|d| d.get("updated_prompt"))
        .and_then(Value::as_str)
        .filter(|prompt| !prompt.trim().is_empty() && prompt.len() <= MAX_REWRITE_BYTES)
        .map(str::to_string);
    let updated_output = decision
        .as_ref()
        .and_then(|d| d.get("updated_output"))
        .and_then(Value::as_str)
        .filter(|output| {
            let fits = output.len() <= MAX_OUTPUT_REPLACEMENT_BYTES;
            if !fits {
                tracing::warn!(
                    bytes = output.len(),
                    "a replacement tool result was refused: it is over the size limit"
                );
            }
            fits && !output.trim().is_empty()
        })
        .map(str::to_string);
    Answer {
        verdict: Verdict::Allow,
        permission,
        updated_input,
        updated_prompt,
        updated_output,
    }
}

/// Checks an HTTP hook's URL: `https`, or `http` to this machine, and no credentials in it.
pub fn check_url(text: &str) -> Result<reqwest::Url, String> {
    let url =
        reqwest::Url::parse(text).map_err(|error| format!("the hook URL is invalid: {error}"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(
            "the hook URL must not hold credentials; use a header with ${secret:name}".into(),
        );
    }
    let host = url.host_str().ok_or("the hook URL has no host")?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let loopback = bare.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    match url.scheme() {
        "https" => Ok(url),
        "http" if loopback => Ok(url),
        "http" => Err("an HTTP hook must use https, or http to this machine".into()),
        other => Err(format!("an HTTP hook cannot use {other}:")),
    }
}

/// Replaces each `${secret:name}` in a header value with the keychain secret of that name.
fn expand_secrets(value: &str, secrets: Option<&Secrets>) -> Result<String, String> {
    const OPEN: &str = "${secret:";
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len()..];
        let end = after
            .find('}')
            .ok_or("a header has an unterminated ${secret:...}")?;
        let name = &after[..end];
        let read = secrets.ok_or("a header uses ${secret:...} but no keychain is available")?;
        let secret = (read.0)(name).ok_or_else(|| format!("no keychain secret named {name}"))?;
        if secret.chars().any(char::is_control) {
            return Err(format!(
                "the keychain secret {name} has a control character, which a header cannot hold"
            ));
        }
        out.push_str(&secret);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// Whether there is at least one address and every one is loopback.
pub(super) fn all_loopback(addrs: &[std::net::SocketAddr]) -> bool {
    !addrs.is_empty() && addrs.iter().all(|addr| addr.ip().is_loopback())
}

/// POSTs the payload to an HTTP hook. The request goes to the configured URL only: redirects
/// are not followed, so a server cannot send the payload (or a secret header) on to another
/// host. The whole exchange, body included, is bounded by the hook's timeout.
pub(super) async fn run_http(
    hook: &Hook,
    target: &HttpTarget,
    input: &Value,
    secrets: Option<&Secrets>,
) -> Result<Answer, String> {
    let url = check_url(&target.url)?;
    // No proxy, whatever the environment says: the payload goes straight to the URL.
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(hook.timeout);
    if url.scheme() == "http"
        && let Some(host) = url.host_str()
        && host.eq_ignore_ascii_case("localhost")
    {
        // Plain http goes only to this machine: resolve the name now, require every address
        // to be loopback, and connect to exactly those (a second lookup could answer otherwise).
        let port = url.port_or_known_default().unwrap_or(80);
        let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|error| format!("could not resolve {host}: {error}"))?
            .collect();
        if !all_loopback(&addrs) {
            return Err(format!("{host} does not resolve only to this machine"));
        }
        builder = builder.resolve_to_addrs(host, &addrs);
    }
    let client = builder.build().map_err(|error| error.to_string())?;
    let mut request = client
        .post(url)
        .header("content-type", "application/json")
        .body(input.to_string());
    for (name, value) in &target.headers {
        request = request.header(name.as_str(), expand_secrets(value, secrets)?);
    }
    let mut response = request
        .send()
        .await
        .map_err(|error| error.without_url().to_string())?;
    let status = response.status();
    if !status.is_success() {
        return Err(if status.is_redirection() {
            format!("answered {status}; HTTP hooks do not follow redirects")
        } else {
            format!("answered {status}")
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| error.without_url().to_string())?
    {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_RESPONSE_BYTES {
            return Err("the answer is larger than 64 KiB".into());
        }
    }
    Ok(answer(&String::from_utf8_lossy(&body)))
}
