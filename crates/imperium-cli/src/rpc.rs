//! Connecting to the daemon: the runtime every command runs on, the lease it holds and the
//! `--remote` choice.

use std::time::Duration;

use anyhow::Context;
use imperium_api::SPAWNED_MARK;
use imperium_cli::client::launch::{Launch, LeaseRequest, attach_via, find_daemon};
use imperium_cli::client::{Client, ClientError, Route, read_endpoint};
use imperium_config::Paths;
use imperium_protocol::methods::{LeaseKind, Peer};

use crate::cli::BUILD_VERSION;
use crate::remote;

/// The `--remote` name of this run, set once before any command runs.
pub(crate) static REMOTE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// Runs a future on a single-threaded runtime; the CLI does one thing at a time.
pub(crate) fn block_on<T>(
    future: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("could not start the async runtime")?
        .block_on(future)
}

/// Set to anything but `0`, `false`, `no` or `off` to stop `imperium` commands from starting
/// `imperium-core` when none runs (for CI and tests).
const NO_SPAWN_ENV: &str = "IMPERIUM_NO_DAEMON_SPAWN";
/// How many seconds a daemon an `imperium` command starts waits with no client and no work
/// before it exits (the daemon's own default is 10).
const IDLE_SECS_ENV: &str = "IMPERIUM_DAEMON_IDLE_SECS";

fn spawn_disabled() -> bool {
    std::env::var(NO_SPAWN_ENV).is_ok_and(|value| {
        !matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "false" | "no" | "off"
        )
    })
}

/// How to start `imperium-core` for this command, when none runs: the one beside this
/// executable, else on the `PATH`, as a daemon that exits when no client and no work uses it.
fn daemon_launch(paths: &Paths) -> Option<Launch> {
    if spawn_disabled() {
        return None;
    }
    let grace = std::env::var(IDLE_SECS_ENV)
        .ok()
        .and_then(|seconds| seconds.trim().parse::<u64>().ok())
        .map(Duration::from_secs);
    let mut launch = Launch::shared(find_daemon()?, grace);
    let log = paths.data_dir().join("imperium-core.log");
    // The daemon writes this file itself; telling it that stderr goes there too keeps each line
    // from appearing twice, while what is not logged (a fault before logging starts) still lands.
    launch
        .envs
        .push(("IMPERIUM_STDERR_LOG".into(), log.clone().into_os_string()));
    launch.log = Some(log);
    Some(launch)
}

/// What this process is doing, for the daemon's list of who holds it open: the subcommand
/// (never its arguments, which may hold a prompt).
pub(crate) fn lease_label() -> String {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--remote" {
            args.next();
        } else if !arg.starts_with('-') {
            return format!("imperium {arg}");
        }
    }
    "imperium".into()
}

/// Connects to the daemon, starting one if none runs, and holds a lease on it for as long as
/// the returned client lives. Returns the client and the daemon's URL.
pub(crate) async fn connect() -> anyhow::Result<(Client, String)> {
    connect_as(LeaseKind::Cli, true).await
}

/// Like [`connect`], but never starts a daemon: for commands that ask about one.
pub(crate) async fn connect_existing() -> anyhow::Result<(Client, String)> {
    connect_as(LeaseKind::Cli, false).await
}

/// Connects as `kind`; with `start`, starts a daemon when none runs (a local one only: a
/// `--remote` daemon is started with `imperium remote connect`).
pub(crate) async fn connect_as(kind: LeaseKind, start: bool) -> anyhow::Result<(Client, String)> {
    connect_via(kind, start, Route::SocketFirst).await
}

/// How `mcp-serve` connects: as a tool, and only over the daemon's local socket when it has one,
/// never falling back to loopback TCP, where the daemon refuses what the MCP server is for
/// (selecting a session's harness, answering permission requests) as not the user's own.
pub(crate) async fn connect_mcp(start: bool) -> anyhow::Result<(Client, String)> {
    connect_via(LeaseKind::Tool, start, Route::Socket).await
}

/// [`connect_as`], reaching the daemon along `route`.
async fn connect_via(
    kind: LeaseKind,
    start: bool,
    route: Route,
) -> anyhow::Result<(Client, String)> {
    let paths = Paths::from_env()?;
    let remote = REMOTE.get().and_then(Option::as_deref);
    let file = match remote {
        Some(name) => remote::endpoint_file(&paths, name)?,
        None => paths.daemon_endpoint_file(),
    };
    // A command the daemon's own agents run (`run_command`, hooks, MCP servers) is a
    // descendant of the daemon: it takes no lease, which would keep the daemon up for as long
    // as the agent waits on it, and starts no daemon.
    let spawned_by_daemon = std::env::var_os(SPAWNED_MARK).is_some();
    if let Some(name) = remote
        && let Some(connected) = remote::connect_tls(&paths, name, kind, spawned_by_daemon).await?
    {
        return Ok(connected);
    }
    let launch = if remote.is_none() && start && !spawned_by_daemon {
        daemon_launch(&paths)
    } else {
        None
    };
    let me = Peer {
        name: "imperium-cli".into(),
        version: BUILD_VERSION.into(),
    };
    let lease = LeaseRequest {
        kind,
        label: lease_label(),
        // A forwarded daemon is on another machine, where this process id means nothing.
        pid: remote.is_none().then(std::process::id),
    };
    let lease = (!spawned_by_daemon).then_some(lease);
    match attach_via(&file, me, lease, launch.as_ref(), route).await {
        Ok((client, endpoint)) => Ok((client, endpoint.url)),
        Err(error @ ClientError::Connect(_)) => Err(anyhow::Error::new(error).context(format!(
            "imperium-core did not answer; it may have stopped without removing {}",
            file.display()
        ))),
        Err(error) => Err(error.into()),
    }
}

/// Whether the daemon of this machine answers (never a `--remote` one).
pub(crate) async fn local_daemon_running() -> bool {
    let Ok(paths) = Paths::from_env() else {
        return false;
    };
    let Ok(endpoint) = read_endpoint(&paths.daemon_endpoint_file()) else {
        return false;
    };
    let me = Peer {
        name: "imperium-cli".into(),
        version: BUILD_VERSION.into(),
    };
    Client::connect(&endpoint, me).await.is_ok()
}
