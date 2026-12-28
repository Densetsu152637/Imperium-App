//! `imperium mcp` and `imperium mcp-serve`: MCP sign-in, and serving the harness or tools.

use clap::Subcommand;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::bail;
use imperium_cli::mcp_bridge::BridgeOptions;

use crate::mcp_login;
use crate::rpc::{REMOTE, block_on, connect_mcp};

#[derive(Debug, Subcommand)]
pub(crate) enum McpCommand {
    /// Sign in to a remote MCP server that uses OAuth. Prints an address to open in your own
    /// browser; the sign-in finishes when the browser returns to this machine.
    Login {
        /// The server's name in your connectors.
        server: String,
    },
    /// Sign out of a remote MCP server: revoke its token where the server allows it, and forget
    /// the tokens kept in the keychain.
    Logout {
        /// The server's name in your connectors.
        server: String,
    },
}

/// Runs one `imperium mcp` subcommand.
pub(crate) fn run(command: McpCommand) -> anyhow::Result<()> {
    match command {
        McpCommand::Login { server } => mcp_login::login(server),
        McpCommand::Logout { server } => mcp_login::logout(server),
    }
}

/// Set in the environment of every stdio MCP server a session starts (`imperium-mcp`).
const MCP_CHILD_MARK: &str = "IMPERIUM_MCP_CHILD";

/// Runs `imperium mcp-serve`: the Claude harness, or with `--tools` Imperium's own tools.
#[allow(clippy::too_many_arguments)]
pub(crate) fn serve(
    tools: bool,
    environment: Option<String>,
    project_dir: Option<PathBuf>,
    session: Option<String>,
    model: Option<String>,
    allow_write: bool,
    approval_timeout_s: u64,
    allow_models: bool,
    http: Option<u16>,
) -> anyhow::Result<()> {
    // A server the daemon started for a session must not serve Imperium back to it. A
    // remote daemon is another daemon, so `--remote` is not a loop.
    if std::env::var_os(MCP_CHILD_MARK).is_some()
        && REMOTE.get().and_then(Option::as_deref).is_none()
    {
        bail!(
            "imperium mcp-serve was started by an Imperium session as one of its MCP \
             servers: it is for outside agents, and serving this daemon to its own \
             sessions would loop"
        );
    }
    let bridge = tools.then(|| BridgeOptions {
        environment,
        project_dir: project_dir.map(|dir| dir.display().to_string()),
        session,
        model,
        allow_write,
        approval_timeout: Duration::from_secs(approval_timeout_s),
    });
    let harness = imperium_cli::mcp_serve::HarnessOptions { allow_models };
    match (http, bridge) {
        (Some(port), bridge) => mcp_serve_http(port, bridge, harness),
        (None, Some(options)) => mcp_serve_tools(options),
        (None, None) => mcp_serve(harness),
    }
}

/// Serves over HTTP on 127.0.0.1 at `port` until Ctrl+C (or SIGTERM).
fn mcp_serve_http(
    port: u16,
    bridge: Option<BridgeOptions>,
    harness: imperium_cli::mcp_serve::HarnessOptions,
) -> anyhow::Result<()> {
    use imperium_cli::mcp_serve::http;
    block_on(async {
        // Starts the daemon as the stdio server does; each session then connects for itself.
        drop(connect_mcp(true).await?);
        let paths = imperium_config::Paths::from_env()?;
        let mut options = http::HttpOptions::new(port, paths.data_dir().to_path_buf());
        options.bridge = bridge;
        options.harness = harness;
        let server = http::bind(options).await?;
        eprintln!(
            "imperium mcp-serve: listening on http://{}{}",
            server.address(),
            http::PATH
        );
        eprintln!(
            "imperium mcp-serve: the bearer token is in {}",
            server.token_file().display()
        );
        server.run(reconnector(), stop_signal()).await
    })
}

/// Completes when the user stops the server.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Serves the Claude harness on standard input and output until the caller closes it. Only
/// protocol messages go to standard output; errors go to standard error.
fn mcp_serve(options: imperium_cli::mcp_serve::HarnessOptions) -> anyhow::Result<()> {
    block_on(async {
        let (client, _) = connect_mcp(true).await?;
        imperium_cli::mcp_serve::serve_harness(
            client,
            Some(reconnector()),
            imperium_cli::mcp_serve::ReconnectPolicy::default(),
            options,
            tokio::io::BufReader::new(tokio::io::stdin()),
            tokio::io::stdout(),
        )
        .await
    })
}

/// Serves Imperium's own tools on standard input and output (`mcp-serve --tools`).
fn mcp_serve_tools(options: BridgeOptions) -> anyhow::Result<()> {
    block_on(async {
        let (client, _) = connect_mcp(true).await?;
        imperium_cli::mcp_serve::serve_tools_reconnecting(
            client,
            reconnector(),
            tokio::io::BufReader::new(tokio::io::stdin()),
            tokio::io::stdout(),
            options,
        )
        .await
    })
}

/// How `mcp-serve` connects to the daemon again when the connection drops: the same endpoint
/// file as the first connection (read again, so a restarted daemon's new address and token are
/// used), and never starting a daemon, so one the user stopped stays stopped.
fn reconnector() -> imperium_cli::mcp_serve::Reconnect {
    std::sync::Arc::new(|| {
        Box::pin(async {
            connect_mcp(false)
                .await
                .map(|(client, _)| client)
                .map_err(|error| error.to_string())
        })
    })
}
