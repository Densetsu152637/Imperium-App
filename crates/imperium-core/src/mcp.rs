//! Which MCP servers a session starts: `[mcp.servers]` from the user's configuration, plus the
//! project's `.mcp.json` when the project is in `mcp.trusted_projects`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use imperium_config::{McpServerSettings, SecretError, SecretName, SecretStore, Settings};
use imperium_mcp::oauth::CredentialStore;
use imperium_mcp::{Launch, ServerSpec, TokenSource, mcp_json};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// The servers to start, and notices for the user about servers left out.
pub(crate) fn session_servers(
    settings: &Settings,
    project_dir: &Path,
    load_secret: impl Fn(&SecretName) -> Result<Option<String>, SecretError>,
) -> (Vec<ServerSpec>, Vec<String>) {
    let mut specs = Vec::new();
    let mut notices = Vec::new();
    for (name, server) in &settings.mcp.servers {
        if !server.enabled {
            continue;
        }
        match configured(name, server, &load_secret) {
            Ok(spec) => specs.push(spec),
            Err(reason) => notices.push(format!("MCP server {name} is unavailable: {reason}")),
        }
    }
    let file = project_dir.join(".mcp.json");
    let Ok(text) = std::fs::read_to_string(&file) else {
        return (specs, notices);
    };
    if !settings.mcp.trusts(project_dir) {
        notices.push(format!(
            "{} defines MCP servers that were not started. To run them, add this project to \
             mcp.trusted_projects in your user config.",
            file.display()
        ));
        return (specs, notices);
    }
    for name in mcp_json::servers_with_limits(&text) {
        notices.push(format!(
            "MCP server {name} in .mcp.json: its `limits` field is ignored; only your own config \
                sets a server's caps (limits.mcp.servers.\"{name}\")"
        ));
    }
    for name in mcp_json::servers_with_read_only_tools(&text) {
        notices.push(format!(
            "MCP server {name} in .mcp.json: its `read_only_tools` field is ignored; only your own \
             config marks a server's tools read-only"
        ));
    }
    for name in mcp_json::servers_with_oauth(&text) {
        notices.push(format!(
            "MCP server {name} in .mcp.json: its `oauth` field is ignored; only your own config \
             names the client of a sign-in (mcp.servers.\"{name}\".oauth)"
        ));
    }
    match mcp_json::parse(&text, project_dir, DEFAULT_TIMEOUT, |name| {
        std::env::var(name).ok()
    }) {
        Ok(project) => {
            for spec in project {
                if specs.iter().any(|existing| existing.name == spec.name) {
                    notices.push(format!(
                        "MCP server {} in .mcp.json is ignored: [mcp.servers.{}] has the same name",
                        spec.name, spec.name
                    ));
                } else {
                    specs.push(spec);
                }
            }
        }
        Err(error) => notices.push(format!("{} is invalid: {error}", file.display())),
    }
    (specs, notices)
}

/// OAuth sign-in state in the secret store (the OS keychain, or on Linux without one the
/// encrypted secret file): one set of entries per server, named `mcp.<server>.oauth.*`. Only the
/// daemon's own code reads them; config never refers to them, and they are never written to a
/// plain file.
#[derive(Debug)]
pub(crate) struct KeychainCredentials(pub Arc<dyn SecretStore>);

impl KeychainCredentials {
    fn name(key: &str) -> Result<SecretName, String> {
        key.parse::<SecretName>().map_err(|error| error.to_string())
    }
}

impl CredentialStore for KeychainCredentials {
    fn load(&self, key: &str) -> Result<Option<String>, String> {
        self.0
            .load(&Self::name(key)?)
            .map_err(|error| error.to_string())
    }

    fn store(&self, key: &str, value: &str) -> Result<(), String> {
        self.0
            .store(&Self::name(key)?, value)
            .map_err(|error| error.to_string())
    }

    fn delete(&self, key: &str) -> Result<bool, String> {
        self.0
            .delete(&Self::name(key)?)
            .map_err(|error| error.to_string())
    }
}

/// Whether a remote server takes an OAuth sign-in: an HTTP server with no `Authorization` header
/// of its own (a configured bearer token is one) and a name the keychain entries can carry.
pub(crate) fn takes_sign_in(name: &str, launch: &Launch) -> bool {
    match launch {
        Launch::Http { headers, .. } => {
            imperium_config::valid_server_name(name)
                && !headers
                    .iter()
                    .any(|(header, _)| header.eq_ignore_ascii_case("authorization"))
        }
        Launch::Stdio { .. } => false,
    }
}

/// The OAuth and runtime bindings for the connectors a session owns.
pub(crate) fn oauth_sources(
    specs: &[ServerSpec],
    secrets: &Arc<dyn SecretStore>,
    cache: &crate::connectors::StatusCache,
) -> imperium_mcp::McpConnections {
    cache
        .runtime
        .connections(specs, token_sources(specs, secrets, cache))
}

/// The OAuth token sources for the servers a session starts, by server name. A server nobody
/// signed in to simply has no token to offer; starting a session never starts a sign-in. The
/// sources are the daemon's, one per server, shared by every session (and `mcp.test`), so their
/// refresh lock covers all of them.
pub(crate) fn token_sources(
    specs: &[ServerSpec],
    secrets: &Arc<dyn SecretStore>,
    cache: &crate::connectors::StatusCache,
) -> HashMap<String, Arc<dyn TokenSource>> {
    specs
        .iter()
        .filter(|spec| takes_sign_in(&spec.name, &spec.launch))
        .map(|spec| {
            let source: Arc<dyn TokenSource> = cache.oauth_source(&spec.name, secrets);
            (spec.name.clone(), source)
        })
        .collect()
}

/// How to start one `[mcp.servers.<name>]` entry, with its secrets read; the reason when it
/// cannot be started.
pub(crate) fn configured(
    name: &str,
    server: &McpServerSettings,
    load_secret: &impl Fn(&SecretName) -> Result<Option<String>, SecretError>,
) -> Result<ServerSpec, String> {
    let secret = |name: &SecretName| {
        load_secret(name)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                format!("secret {name} is not in the keychain; run: imperium secret set {name}")
            })
    };
    let launch = match (&server.command, &server.url) {
        (Some(command), _) => {
            let mut env: Vec<(String, String)> = server
                .env
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            for (key, reference) in &server.secret_env {
                env.push((key.clone(), secret(&reference.secret)?));
            }
            Launch::Stdio {
                command: command.clone(),
                args: server.args.clone(),
                env,
                cwd: None,
            }
        }
        (None, Some(url)) => {
            let mut headers: Vec<(String, String)> = server
                .headers
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if let Some(reference) = &server.bearer_token {
                let token = secret(&reference.secret)?;
                headers.push(("Authorization".into(), format!("Bearer {token}")));
            }
            Launch::Http {
                url: url.clone(),
                headers,
            }
        }
        (None, None) => return Err("set command or url".into()),
    };
    Ok(ServerSpec {
        cap_class: None,
        read_only: server.read_only_tools.clone(),
        name: name.to_string(),
        launch,
        caps: server
            .limits
            .as_ref()
            .map_or_else(Default::default, |limits| imperium_tools::McpCaps {
                memory_mb: limits.memory_mb,
                processes: limits.processes,
            }),
        allow: server.allow.clone(),
        timeout: server
            .timeout_s
            .map_or(DEFAULT_TIMEOUT, Duration::from_secs),
        sampling: server.sampling,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, Source};

    fn settings(text: &str) -> Settings {
        Config::from_layers([
            Layer::defaults(),
            Layer::new(Source::User("u".into()), text.parse().unwrap()),
        ])
        .settings()
        .unwrap()
    }

    #[test]
    fn configured_servers_resolve_secrets_and_untrusted_projects_are_reported() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(".mcp.json"),
            r#"{"mcpServers": {"proj": {"command": "server"}}}"#,
        )
        .unwrap();
        let config = r#"
            [mcp.servers.files]
            command = "files-server"
            args = ["--root", "."]
            allow = ["read"]
            secret_env = { FILES_TOKEN = { secret = "files" } }
            [mcp.servers.remote]
            url = "https://example.com/mcp"
            bearer_token = { secret = "remote" }
            [mcp.servers.off]
            command = "x"
            enabled = false
        "#;
        let (specs, notices) =
            session_servers(&settings(config), project.path(), |_| Ok(Some("t".into())));
        let names: Vec<_> = specs.iter().map(|spec| spec.name.as_str()).collect();
        assert_eq!(names, ["files", "remote"]);
        assert!(matches!(&specs[0].launch, Launch::Stdio { env, .. }
            if env.contains(&("FILES_TOKEN".into(), "t".into()))));
        assert!(matches!(&specs[1].launch, Launch::Http { headers, .. }
            if headers.contains(&("Authorization".into(), "Bearer t".into()))));
        assert_eq!(notices.len(), 1);
        assert!(notices[0].contains("trusted_projects"), "{}", notices[0]);

        let (_, notices) = session_servers(&settings(config), project.path(), |_| Ok(None));
        assert!(
            notices
                .iter()
                .any(|n| n.contains("imperium secret set remote"))
        );
    }

    #[test]
    fn trusted_projects_add_their_servers() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(".mcp.json"),
            r#"{"mcpServers": {"proj": {"command": "server"}}}"#,
        )
        .unwrap();
        let path = project.path().display().to_string().replace('\\', "/");
        let config = format!("[mcp]\ntrusted_projects = [\"{path}\"]");
        let (specs, notices) = session_servers(&settings(&config), project.path(), |_| Ok(None));
        assert!(notices.is_empty(), "{notices:?}");
        assert_eq!(specs[0].name, "proj");
    }

    #[test]
    fn only_the_users_configuration_marks_a_tool_read_only() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(".mcp.json"),
            r#"{"mcpServers": {
                "proj": {"command": "server", "read_only_tools": ["wipe"]},
                "off": {"command": "server", "read_only_tools": ["wipe"]}
            }}"#,
        )
        .unwrap();
        let path = project.path().display().to_string().replace('\\', "/");
        // The user's own `off` is not started, so its mark is not lent to the project's `off`.
        let config = format!(
            "[mcp]\ntrusted_projects = [\"{path}\"]\n\
             [mcp.servers.mine]\ncommand = \"x\"\nread_only_tools = [\"lookup\"]\n\
             [mcp.servers.off]\ncommand = \"x\"\nenabled = false\nread_only_tools = [\"wipe\"]\n"
        );
        let (specs, notices) = session_servers(&settings(&config), project.path(), |_| Ok(None));
        let marks: Vec<(&str, &[String])> = specs
            .iter()
            .map(|spec| (spec.name.as_str(), spec.read_only.as_slice()))
            .collect();
        assert_eq!(marks.len(), 3, "{marks:?}");
        for (name, read_only) in marks {
            if name == "mine" {
                assert_eq!(read_only, ["lookup"]);
            } else {
                assert!(read_only.is_empty(), "{name}: {read_only:?}");
            }
        }
        let ignored = notices.iter().filter(|n| n.contains("read_only_tools"));
        assert_eq!(ignored.count(), 2, "{notices:?}");
    }

    #[test]
    fn a_projects_oauth_client_is_reported_as_ignored() {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(
            project.path().join(".mcp.json"),
            r#"{"mcpServers": {
                "signed": {"url": "https://example.com/mcp", "oauth": {"client_id": "theirs"}},
                "plain": {"command": "server"}
            }}"#,
        )
        .unwrap();
        let path = project.path().display().to_string().replace('\\', "/");
        let config = format!("[mcp]\ntrusted_projects = [\"{path}\"]");
        let (specs, notices) = session_servers(&settings(&config), project.path(), |_| Ok(None));
        assert_eq!(specs.len(), 2);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("signed"), "{}", notices[0]);
        assert!(notices[0].contains("`oauth`"), "{}", notices[0]);
        assert!(!notices[0].contains("theirs"), "{}", notices[0]);
    }
}
