//! Starting a server: the process or the HTTP client, and the environment a child gets.

use super::handshake::initialize;
use super::pool::{CHILD_MARK, CLEAN_ENV, SPAWNED_MARK};
use super::server::{Live, Server, failed_start};
use super::{Launch, ServerSpec};
use crate::client::{Client, McpError, TokenSource};
use imperium_tools::{CapClass, CapScope, RunSpec, SpawnIo, Supervised};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use tokio::process::Command;

/// The only variables of the daemon's own environment a plugin's hook or stdio server inherits:
/// `PATH`, `HOME` or `USERPROFILE`, `SYSTEMROOT`, `TEMP`, `TMP`, `LANG`, `LC_*`, `TERM`, and on
/// Windows `APPDATA`, `LOCALAPPDATA`, `PATHEXT` and `COMSPEC`; and the spawned-by-daemon mark.
/// Nothing else: not `IMPERIUM_*`, the daemon's token, or any secret in its environment.
pub fn plugin_child_env() -> Vec<(String, String)> {
    let allowed = |name: &str| {
        let upper = name.to_ascii_uppercase();
        matches!(
            upper.as_str(),
            "PATH" | "HOME" | "USERPROFILE" | "SYSTEMROOT" | "TEMP" | "TMP" | "LANG" | "TERM"
        ) || upper.starts_with("LC_")
            || (cfg!(windows)
                && matches!(
                    upper.as_str(),
                    "APPDATA" | "LOCALAPPDATA" | "PATHEXT" | "COMSPEC"
                ))
    };
    let mut env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(key, _)| allowed(key))
        .collect();
    env.push((SPAWNED_MARK.to_string(), "1".to_string()));
    env
}

/// Whether a stdio launch runs `imperium mcp-serve` (the harness or the tools bridge): the
/// `imperium` binary, in any spelling of its path or `.exe`, and the `mcp-serve` word, in the
/// arguments or inside a single shell-style argument such as `imperium mcp-serve --tools`.
pub fn is_own_bridge(command: &str, args: &[String]) -> bool {
    let words: Vec<String> = std::iter::once(command)
        .chain(args.iter().map(String::as_str))
        .flat_map(str::split_whitespace)
        .map(|word| {
            let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
            let name = name
                .trim_matches(|c| c == '"' || c == '\'')
                .to_ascii_lowercase();
            name.strip_suffix(".exe").unwrap_or(&name).to_string()
        })
        .collect();
    words
        .iter()
        .any(|word| word == "imperium" || word == "imperium-cli")
        && words.iter().any(|word| word == "mcp-serve")
}

/// What a server reports when it needs a sign-in the user has not done (or that expired).
pub const NEEDS_SIGN_IN: &str = "needs sign-in";

use super::runtime::Slot;

pub(super) async fn start(
    spec: ServerSpec,
    auth: Option<Arc<dyn TokenSource>>,
    runtime: Arc<Slot>,
) -> Result<Server, String> {
    // Imperium's own server bridge is for outside agents. A session that connected to it would
    // call back into the daemon it runs in.
    if let Launch::Stdio { command, args, .. } = &spec.launch
        && is_own_bridge(command, args)
    {
        return Err(format!(
            "{} is Imperium's own MCP server (`imperium mcp-serve`), which is for other \
                agents to use Imperium: it is not started from inside Imperium, so tool \
                calls cannot loop back into this daemon",
            spec.name
        ));
    }
    let (client, process) = launch(&spec, auth.clone()).await?;
    runtime.starting(&client, process.as_ref());
    let (tools, prompts) = match initialize(&client, &spec).await {
        Ok(listed) => listed,
        Err(error) => {
            let needs_sign_in = matches!(&error, McpError::AuthRequired(_)) && auth.is_some();
            let reason = match error {
                McpError::AuthRequired(_) if auth.is_some() => format!(
                    "{NEEDS_SIGN_IN}: run `imperium mcp login {}` or use Sign in on the server in Connectors",
                    spec.name
                ),
                McpError::AuthRequired(_) => {
                    "the server answered 401: its credentials were refused".to_string()
                }
                other => other.to_string(),
            };
            // A cap that stopped the server meanwhile is the reason, not the closed pipe.
            let (reason, ended) = failed_start(process.as_ref(), reason).await;
            if needs_sign_in {
                runtime.needs_sign_in();
            } else {
                runtime.failed(ended, process.as_ref());
            }
            return Err(reason);
        }
    };
    runtime.connected(&client, process.as_ref());
    Ok(Server {
        runtime,
        name: spec.name.clone(),
        spec,
        auth,
        tools,
        prompts,
        live: tokio::sync::Mutex::new(Live { client, process }),
        restarts: Mutex::default(),
    })
}

/// The class of a stdio server's unit.
fn cap_class(spec: &ServerSpec) -> CapClass {
    spec.cap_class.unwrap_or(CapClass::Mcp)
}

/// Connects to the server `spec` names: a stdio one starts as a process in its unit (the `mcp`
/// class, with the caps the user set for it by name or for the class, unless the spec names
/// another class), an HTTP one needs no
/// process. The server has not been spoken to yet.
pub(super) async fn launch(
    spec: &ServerSpec,
    auth: Option<Arc<dyn TokenSource>>,
) -> Result<(Arc<Client>, Option<Supervised>), String> {
    let (client, process) = match &spec.launch {
        Launch::Stdio {
            command,
            args,
            env,
            cwd,
        } => {
            let mut process = Command::new(command);
            // A server inherits nothing beyond stdio (not a terminal pane's pseudo terminal
            // that another thread has not yet marked close-on-exec).
            imperium_ipc::close_inherited_on_exec(process.as_std_mut());
            let clean = env.iter().any(|(key, _)| key == CLEAN_ENV);
            if clean {
                process.env_clear().envs(plugin_child_env());
            }
            // The GitHub CLI's login is not inherited; a server that needs a token gets it from its
            // own configured variables, which are set below.
            for name in ["GH_TOKEN", "GITHUB_TOKEN", "GH_CONFIG_DIR"] {
                process.env_remove(name);
            }
            process
                .args(args)
                .envs(
                    env.iter()
                        .filter(|(key, _)| key != CLEAN_ENV)
                        .map(|(key, value)| (key, value)),
                )
                // Set after the configured variables, so they cannot clear it: a started
                // `imperium mcp-serve` sees it and refuses to serve its own daemon.
                .env(CHILD_MARK, "1");
            if let Some(cwd) = cwd {
                process.current_dir(cwd);
            }
            let scope = CapScope {
                server: Some(spec.name.clone()),
                ..CapScope::default()
            };
            let label = format!("MCP server {}: {command}", spec.name);
            let run = RunSpec::new(cap_class(spec), &label, &scope, None)
                .with_clean_env(clean)
                .with_mcp_caps(spec.caps);
            // Nothing the server prints on stderr is read, so it goes nowhere.
            let io = SpawnIo::new(Stdio::piped(), Stdio::piped(), Stdio::null());
            let started = imperium_tools::start_supervised(process, run, io)
                .map_err(|error| format!("could not start {command}: {error}"))?;
            let (Some(stdin), Some(stdout)) = (started.stdin, started.stdout) else {
                return Err("the server's standard streams are unavailable".into());
            };
            (
                Client::over_stream(stdout, stdin, spec.timeout),
                Some(started.process),
            )
        }
        Launch::Http { url, headers } => (
            Client::over_http_with(url.clone(), headers.clone(), spec.timeout, auth),
            None,
        ),
    };
    if spec.sampling {
        client.allow_sampling();
    }
    Ok((Arc::new(client), process))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_spec_that_names_a_class_leaves_the_mcp_class() {
        let mut spec = ServerSpec {
            name: "lookup".into(),
            launch: Launch::Http {
                url: "http://127.0.0.1:1".into(),
                headers: Vec::new(),
            },
            caps: Default::default(),
            cap_class: None,
            allow: Vec::new(),
            timeout: std::time::Duration::from_secs(1),
            sampling: false,
            read_only: Vec::new(),
        };
        assert_eq!(cap_class(&spec), CapClass::Mcp);
        spec.cap_class = Some(CapClass::Lookup);
        assert_eq!(cap_class(&spec), CapClass::Lookup);
    }
}
