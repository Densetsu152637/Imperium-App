use std::fs::{File, TryLockError};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, bail};
use imperium_config::{
    AutoSecrets, DirectorySecrets, Paths, SecretBackend, SecretStore, SecretsStore, Settings,
};
use imperium_core::{AccessToken, DaemonState, EndpointFile};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);
/// How long a shared daemon (`--exit-when-idle`) waits with no client and no work by default:
/// long enough that one command after another reuses it.
const IDLE_GRACE: Duration = Duration::from_secs(10);
/// How long shutdown waits for sessions' background commands to be killed.
const BACKGROUND_STOP_WAIT: Duration = Duration::from_secs(5);
/// Set by a client that sends the daemon's stderr into a file, to that file's path: when it is
/// this daemon's log, a line is not written to both.
const STDERR_LOG_ENV: &str = "IMPERIUM_STDERR_LOG";
/// How large the log may grow before a start moves it aside (one earlier file is kept).
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;

/// Where the daemon's log goes: stderr and `<data>/imperium-core.log`, which the daemon writes
/// itself so that it has one however it was started.
#[derive(Debug, Default)]
struct DaemonLog {
    path: Option<PathBuf>,
    file: Mutex<Option<File>>,
    stderr_is_file: bool,
}

impl DaemonLog {
    /// Opens the log in `paths`' data folder; without one the daemon logs to stderr only.
    fn open(path: PathBuf, stderr_is_file: bool) -> std::io::Result<Self> {
        let file = append_to(&path)?;
        Ok(DaemonLog {
            path: Some(path),
            file: Mutex::new(Some(file)),
            stderr_is_file,
        })
    }

    /// Starts a new file when this one is large. Only for the daemon that holds the
    /// single-instance lock; a client that redirects stderr here has rotated it already.
    fn rotate(&self) -> std::io::Result<()> {
        let Some(path) = self.path.as_ref().filter(|_| !self.stderr_is_file) else {
            return Ok(());
        };
        if std::fs::metadata(path)?.len() <= MAX_LOG_BYTES {
            return Ok(());
        }
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        std::fs::rename(path, path.with_extension("log.old"))?;
        *file = Some(append_to(path)?);
        Ok(())
    }
}

fn append_to(path: &std::path::Path) -> std::io::Result<File> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    File::options().create(true).append(true).open(path)
}

/// One writer on a [`DaemonLog`].
struct LogWriter(Arc<DaemonLog>);

impl Write for LogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut file = self.0.file.lock().unwrap_or_else(PoisonError::into_inner);
        // A closed stderr must not keep the line out of the file.
        let stderr = if self.0.stderr_is_file && file.is_some() {
            Ok(())
        } else {
            std::io::stderr().write_all(bytes)
        };
        match file.as_mut() {
            Some(file) => file.write_all(bytes)?,
            None => stderr?,
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The log of this daemon's home, or stderr alone (with the reason) when it cannot be opened.
fn open_log() -> (Arc<DaemonLog>, Option<String>) {
    let opened = Paths::from_env()
        .map_err(|error| error.to_string())
        .and_then(|paths| {
            let path = paths.data_dir().join("imperium-core.log");
            let stderr_is_file =
                std::env::var_os(STDERR_LOG_ENV).is_some_and(|file| path.as_os_str() == file);
            DaemonLog::open(path, stderr_is_file).map_err(|error| error.to_string())
        });
    match opened {
        Ok(log) => (Arc::new(log), None),
        Err(error) => (Arc::default(), Some(error)),
    }
}

fn main() -> anyhow::Result<()> {
    if std::env::args()
        .skip(1)
        .any(|arg| matches!(arg.as_str(), "--version" | "-V"))
    {
        println!("imperium-core {}", imperium_core::BUILD_VERSION);
        return Ok(());
    }
    // The CAS server's launcher (`imperium-core confine --profile cas -- ...`): the daemon starts
    // itself so on Windows to put the server in its AppContainer. It runs before anything of the
    // daemon starts and never returns.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "confine")
    {
        std::process::exit(imperium_tools::confine::run_launcher(
            std::env::args_os().skip(2),
        ));
    }
    // The built-in reference server (`imperium-core lookup-serve --pack ...`): an MCP server on
    // stdin and stdout over the named packs. Like the launcher it starts nothing of the daemon.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "lookup-serve")
    {
        std::process::exit(imperium_lookup::run_serve(std::env::args_os().skip(2)));
    }
    // Before anything reads the environment: a confined command starts through this program.
    imperium_core::run_sandbox_launcher_if_asked();
    imperium_core::run_pty_supervisor_if_asked();
    imperium_core::run_limit_if_asked();
    imperium_core::run_runtime_promote_if_asked();
    // The hidden child that draws a PDF's pages, started from this program.
    if let Some(code) = imperium_media::pdf_draw::serve_page_drawing() {
        std::process::exit(code);
    }
    let (log, log_error) = open_log();
    let writer = Arc::clone(&log);
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("IMPERIUM_LOG").unwrap_or_else(|_| EnvFilter::new("info")),
        )
        // The same text goes to the file, which takes no terminal colours.
        .with_ansi(false)
        // Every Imperium Cloud key is masked in the log, whoever logged it.
        .with_writer(imperium_core::Redacting(move || {
            LogWriter(Arc::clone(&writer))
        }))
        .init();
    imperium_core::log_panics();
    if let Some(error) = log_error {
        tracing::warn!(%error, "could not open the log file; logging to stderr only");
    }
    // One worker per core (Tokio's default): every agent is a task, so busy agents spread
    // across cores while idle ones cost nothing (see docs/02-architecture.md).
    tokio::runtime::Builder::new_multi_thread()
        .thread_name("imperium-core-worker")
        .enable_all()
        .build()
        .context("could not start the I/O runtime")?
        .block_on(run(&log))
        .inspect_err(|error| tracing::error!("imperium-core stopped with an error: {error:#}"))
}

async fn run(log: &DaemonLog) -> anyhow::Result<()> {
    let idle_grace = exit_when_idle(std::env::args().skip(1))?;
    let paths = Paths::from_env()?;
    // Once: writes `models.local.enabled` explicitly (on for a setup that had local models, else
    // off) so an unset switch means off from then on.
    match imperium_config::migrate_local_switch(&paths, std::env::vars()) {
        Ok(Some(on)) => tracing::info!(
            enabled = on,
            "local models: wrote models.local.enabled once (on when local models were already set up, off otherwise)"
        ),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not migrate models.local.enabled"),
    }
    // Moves settings written under the names Cursus had before; until then they are read as they
    // are.
    match imperium_config::migrate_runtime_name(&paths, std::env::vars()) {
        Ok(true) => tracing::info!("moved the earlier runtime settings to runtime.cursus"),
        Ok(false) => {}
        Err(error) => tracing::warn!(
            %error,
            "could not move the earlier runtime settings to runtime.cursus; they are still read"
        ),
    }
    let config = imperium_config::load(&paths, None, std::env::vars())?;
    for warning in config.warnings() {
        tracing::warn!("{warning}");
    }
    let settings = config.settings()?;
    // Before anything is written: a SIGTERM (`docker stop`) that arrives while the daemon starts
    // is held until the shutdown path below can run.
    let mut terminate = Terminate::listen()?;
    // Where the units will live (a delegated cgroup on Linux), decided before the lock so a
    // daemon that fails here has published nothing. A daemon started on demand ignores
    // `IMPERIUM_CGROUP_ROOT`.
    let limits_outcome = imperium_core::limits::bootstrap(idle_grace.is_some());
    std::fs::create_dir_all(paths.data_dir())
        .with_context(|| format!("could not create {}", paths.data_dir().display()))?;
    let _lock = acquire_single_instance_lock(&paths)?;
    if let Err(error) = log.rotate() {
        tracing::warn!(%error, "could not start a new log file");
    }
    // Says so when the last run crashed or was killed.
    let marker = imperium_core::RunMarker::begin(paths.data_dir())
        .inspect_err(
            |error| tracing::warn!(%error, "a crash or kill of this run will not be reported"),
        )
        .ok();
    if let Some(limits) = imperium_core::limits::LimitsState::start(&paths, limits_outcome) {
        imperium_core::limits::install(limits);
    }
    end_children_with_daemon();
    // Code mode's Windows labels are set only when code mode is enabled
    // (`imperium_core::code_mode::enable`), not on every start.

    let listener = TcpListener::bind(SocketAddr::from((
        Ipv4Addr::LOCALHOST,
        settings.daemon.port,
    )))
    .await
    .with_context(|| format!("could not listen on port {}", settings.daemon.port))?;
    let address = listener.local_addr()?;
    // A command in the OS sandbox must not reach the daemon (see `imperium_tools::hide_loopback_port`).
    imperium_tools::hide_loopback_port(address.port());
    let token = AccessToken::generate().context("could not generate an access token")?;
    // `daemon.socket` (on by default): the same protocol on a socket only this user can open. It
    // is bound after the single-instance lock, so a leftover socket from a crash is safe to
    // replace. A socket that cannot be opened is logged rather than fatal: the loopback listener
    // still serves the app, only evaluation runs and plugin approvals need the socket.
    // A folder chosen with `daemon.socket_dir` (the server image's, bind-mounted from the host) is
    // the one way in over SSH, so a folder the daemon refuses (a link, another owner, group or
    // other bits) stops the start with the reason instead of leaving a server nobody can reach.
    // A Windows daemon listens on a named pipe, which has no folder: the setting is ignored, and
    // a pipe that cannot open stays a warning.
    let socket_dir = if cfg!(windows) {
        if settings.daemon.socket_dir.is_some() {
            tracing::warn!("ignoring daemon.socket_dir: the daemon listens on a named pipe here");
        }
        None
    } else {
        settings.daemon.socket_dir.as_deref()
    };
    let ipc = if settings.daemon.socket {
        let bound = match socket_dir {
            Some(folder) => imperium_ipc::Listener::bind_in(folder),
            None => imperium_ipc::Listener::bind(paths.data_dir()),
        };
        match bound {
            Ok(listener) => {
                tracing::info!(socket = %listener.address(), "listening on a local socket");
                Some(listener)
            }
            Err(error) if socket_dir.is_some() => {
                return Err(error).with_context(|| {
                    format!(
                        "daemon.socket_dir {} was refused",
                        socket_dir
                            .map(|folder| folder.display().to_string())
                            .unwrap_or_default()
                    )
                });
            }
            Err(error) => {
                tracing::warn!(%error, data_dir = %paths.data_dir().display(), "could not open the local socket; evaluation runs and plugin approvals need it");
                None
            }
        }
    } else {
        None
    };
    let _endpoint = EndpointFile::write(
        &paths.daemon_endpoint_file(),
        &DaemonEndpoint {
            url: format!("ws://{address}/rpc"),
            token: token.as_str().to_string(),
            pid: std::process::id(),
            protocol: PROTOCOL_VERSION,
            socket: ipc.as_ref().map(imperium_ipc::Listener::address),
        },
    )
    .context("could not write the endpoint file")?;
    // In a chosen socket folder the daemon also writes `endpoint.json`: the same endpoint, with
    // the socket named relative to the folder, which `imperium remote connect --server-dir`
    // reads over SSH with `cat`. Written after the socket exists and removed with it.
    let _socket_endpoint = match (socket_dir, &ipc) {
        (Some(folder), Some(_)) if cfg!(unix) => Some(
            EndpointFile::write(
                &Paths::socket_dir_endpoint_file(folder),
                &DaemonEndpoint {
                    url: format!("ws://{address}/rpc"),
                    token: token.as_str().to_string(),
                    pid: std::process::id(),
                    protocol: PROTOCOL_VERSION,
                    socket: Some(imperium_config::SOCKET_FILE.to_string()),
                },
            )
            .context("could not write endpoint.json in the socket folder")?,
        ),
        _ => None,
    };
    // The folder was checked when the socket was bound; this says it is still the same folder now
    // that the token has been written into it.
    if let Some(ipc) = &ipc {
        ipc.verify_folder()
            .context("the socket folder changed while the daemon was starting")?;
    }
    tracing::info!(%address, protocol = %PROTOCOL_VERSION, "imperium-core listening");

    let (stop, _) = watch::channel(false);
    let local = imperium_core::LocalRuntime::start(&paths, &settings);
    let (secrets, secrets_fallback) = open_secret_store(&paths, &settings)?;
    let daemon = DaemonState::with_secrets(paths.clone(), settings, local, secrets);
    daemon.remember_config(&config);
    if let Some(warning) = secrets_fallback {
        daemon.set_secrets_fallback(warning);
    }
    // An unset `isolation.tier` becomes `os` where the OS sandbox works here, else `policy` with
    // a notice in each session; before any session starts or resumes.
    daemon.resolve_isolation_default(imperium_tools::probe_os_tier);
    daemon.start_pets();
    daemon.reconcile_workspaces();
    // After the working folders are in place, before sessions resume and read `Memory.md`.
    daemon.migrate_memory();
    // Before any session loads plugins: records what is installed so nothing that runs today stops.
    daemon.migrate_plugins();
    // Before a resumed session can search: stops the search server a killed daemon left running.
    daemon.sweep_local_search();
    // Before any session runs: a restored data folder freezes the sessions it had handed over.
    daemon.check_handover_restore();
    let resumed = daemon.resume_sessions();
    // After the sessions are open: a run goes on in its own.
    daemon.resume_workflows();
    // Temporary environments (made for an MCP agent's task) whose sessions ended while the
    // daemon was down.
    let swept = daemon.sweep_temporary_environments();
    if swept > 0 {
        tracing::info!(
            environments = swept,
            "removed temporary environments left behind"
        );
    }
    if resumed > 0 {
        tracing::info!(
            sessions = resumed,
            "continued sessions from before the restart"
        );
    }
    match daemon.start_phone().await {
        Ok(Some(address)) => {
            imperium_tools::hide_loopback_port(address.port());
            tracing::info!(%address, "phones can connect");
        }
        Ok(None) => {}
        // Phones are optional: a refused or failed listener leaves the daemon running without
        // one, and `imperium phone pair` says the listener is off.
        Err(error) => tracing::error!(%error, "the phone listener is off"),
    }
    match daemon.start_openai().await {
        Ok(Some(address)) => {
            imperium_tools::hide_loopback_port(address.port());
            tracing::info!(%address, "the OpenAI-compatible API is on");
        }
        Ok(None) => {}
        // The API is optional: the daemon runs without it, and `api.get` says why.
        Err(error) => tracing::error!(%error, "the OpenAI-compatible API did not start"),
    }
    // Off unless `remote.tls.listen` is set; a refusal is logged with its reason and the daemon
    // runs on without it. Held until the daemon stops.
    let _remote_tls = imperium_core::remote_tls::start(&daemon)
        .await
        .ok()
        .flatten();
    // Off unless the user turned worker mode on.
    #[cfg(feature = "pool")]
    match imperium_core::pool::resume(&daemon).await {
        Ok(Some(address)) => tracing::info!(%address, "paired computers can connect"),
        Ok(None) => {}
        Err(error) => tracing::error!(%error, "worker mode did not start"),
    }
    // Connects only to computers the user paired as ones to send work to, on the local network.
    #[cfg(feature = "pool")]
    if let Err(error) = imperium_core::pool::start(&daemon) {
        tracing::error!(%error, "the machine pool is off");
    }
    daemon.start_load_monitor();
    daemon.start_project_agents();
    // After the sessions and agents are back: what an update's snapshot adds to them.
    daemon.restore_handoff();
    daemon.start_initiative();
    daemon.start_team();
    // After the agents started, so their sessions are known.
    daemon.sweep_orphan_scratch();
    daemon.sweep_partial_uploads();
    daemon.start_scheduler();
    daemon.start_memory_consolidation();
    daemon.start_cloud();
    // Pull-request data over the API with `gh`'s token; failed-check logs still through `gh`.
    match imperium_core::daemon_github(
        daemon.settings().github.token_source,
        Arc::clone(daemon.secrets()),
    ) {
        Ok(github) => daemon.start_autofix(std::sync::Arc::new(github)),
        Err(error) => tracing::warn!(%error, "GitHub auto-fix did not start"),
    }
    daemon.start_auto_archive();
    daemon.start_bundle_sweep();
    daemon.start_terminal_sweeper();
    daemon.start_session_index();
    // A daemon a client started for itself exits when no client and no work uses it. The clock
    // starts here, after the slow part of starting, so a client that is waiting has its grace.
    if let Some(grace) = idle_grace {
        tracing::info!(
            grace_s = grace.as_secs(),
            "exits when no client or work uses it"
        );
    }
    daemon.start_lifetime(idle_grace);
    // A hand edit of models.toml applies without a restart, as a save from the app does.
    imperium_core::watch_models_file(daemon.clone());
    let ipc_server = ipc.map(|listener| {
        tokio::spawn(imperium_core::serve_ipc(
            listener,
            token.clone(),
            daemon.clone(),
            wait_for_stop(stop.subscribe()),
        ))
    });
    let server = tokio::spawn(imperium_core::serve(
        listener,
        token,
        daemon.clone(),
        wait_for_stop(stop.subscribe()),
    ));
    // Only now: it asks the secret store about every recorded session.
    daemon.start_moving_ratio_entries();
    // Ctrl+C, SIGTERM (`docker stop`, a service manager), or a client's `system.shutdown` (the
    // desktop app's Stop, `imperium daemon stop`).
    tokio::select! {
        signal = tokio::signal::ctrl_c() => signal.context("could not listen for Ctrl+C")?,
        () = terminate.received() => tracing::info!("SIGTERM received"),
        () = daemon.shutdown_requested() => {}
    }
    tracing::info!("shutting down");
    // Background commands and terminals must not outlive the daemon; both end at once, within
    // the same wait.
    tokio::join!(
        daemon.stop_background_processes(BACKGROUND_STOP_WAIT),
        daemon.stop_terminals(BACKGROUND_STOP_WAIT),
    );
    // Containers of stopped commands are removed by ID in the background: let those removals
    // finish (briefly) so none is left running once the daemon is gone.
    let left = tokio::task::spawn_blocking(|| {
        imperium_tools::flush_container_removals(BACKGROUND_STOP_WAIT)
    })
    .await
    .unwrap_or(0);
    if left > 0 {
        tracing::warn!(left, "container removals still running at shutdown");
    }
    if tokio::time::timeout(BACKGROUND_STOP_WAIT, daemon.stop_speech())
        .await
        .is_err()
    {
        tracing::warn!("the local speech server did not stop in time");
    }
    if tokio::time::timeout(BACKGROUND_STOP_WAIT, daemon.stop_local_search())
        .await
        .is_err()
    {
        tracing::warn!("the local search server did not stop in time");
    }
    stop.send(true).ok();
    // Open WebSocket connections can hold graceful shutdown; stop waiting after a grace period.
    // The local socket's file is removed when its server ends.
    let both = async {
        if let Some(ipc_server) = ipc_server {
            ipc_server
                .await
                .context("local socket server task failed")??;
        }
        server.await.context("server task failed")??;
        anyhow::Ok(())
    };
    let stopped = tokio::time::timeout(SHUTDOWN_GRACE, both).await;
    daemon.finish_local_recovery().await;
    match stopped {
        Ok(result) => result?,
        Err(_) => tracing::warn!("connections still open after the grace period; exiting"),
    }
    if let Some(marker) = marker
        && let Err(error) = marker.finish()
    {
        tracing::warn!(%error, "could not record that the daemon stopped cleanly");
    }
    Ok(())
}

/// SIGTERM, on Unix: it runs the same shutdown as Ctrl+C. Elsewhere it never arrives.
struct Terminate {
    #[cfg(unix)]
    signal: tokio::signal::unix::Signal,
}

impl Terminate {
    fn listen() -> anyhow::Result<Self> {
        Ok(Terminate {
            #[cfg(unix)]
            signal: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .context("could not listen for SIGTERM")?,
        })
    }

    async fn received(&mut self) {
        #[cfg(unix)]
        {
            if self.signal.recv().await.is_some() {
                return;
            }
        }
        std::future::pending::<()>().await;
    }
}

/// Resolves when the daemon is told to stop (or its sender is gone, which means the same).
/// The store the daemon keeps secrets in: the read-only folder of Docker secrets with
/// `secrets.store = "directory"` (recorded in the data folder for `imperium secret` to follow,
/// and never written), else the OS keychain or, where there is none, the encrypted file.
/// With it, the warning to show when that is the encrypted file.
fn open_secret_store(
    paths: &Paths,
    settings: &Settings,
) -> anyhow::Result<(Arc<dyn SecretStore>, Option<String>)> {
    if settings.secrets.store == SecretsStore::Directory {
        let directory = &settings.secrets.directory;
        if let Err(error) = imperium_config::record_directory_backend(paths) {
            tracing::warn!(%error, "could not record which secret store the daemon uses; `imperium secret` will read the configuration instead");
        }
        if directory.is_dir() {
            tracing::info!(directory = %directory.display(), "secrets are read from a folder of read-only files; the daemon never writes them");
        } else {
            tracing::warn!(directory = %directory.display(), "the secrets folder does not exist, so no secret is stored");
        }
        return Ok((Arc::new(DirectorySecrets::new(directory.clone())), None));
    }
    imperium_config::forget_directory_backend(paths);
    let auto_secrets =
        AutoSecrets::open_daemon(paths).context("could not open the secret store")?;
    let mut fallback = None;
    match auto_secrets.backend() {
        SecretBackend::Keychain => match auto_secrets.migrate() {
            Ok(report) if report.moved > 0 => tracing::info!(
                moved = report.moved,
                "moved secrets from the encrypted file into the OS keychain"
            ),
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "could not move the encrypted secret file into the keychain")
            }
        },
        SecretBackend::EncryptedFile => {
            let warning = auto_secrets.fallback_warning();
            tracing::warn!("{warning}");
            fallback = Some(warning);
        }
    }
    Ok((Arc::new(auto_secrets), fallback))
}

async fn wait_for_stop(mut signal: watch::Receiver<bool>) {
    let _ = signal.wait_for(|stopping| *stopping).await;
}

/// On Windows, puts the daemon in a job that ends every process in it when the daemon goes, by
/// whatever means (a crash, Task Manager, a forced stop): its servers, commands and MCP servers
/// then never outlive it. The job is nested in any the daemon was started in, and the jobs that
/// background commands make for themselves nest in this one. Elsewhere the servers are written
/// to a ledger and the next daemon ends what a killed one left (`imperium_local::ledger`).
fn end_children_with_daemon() {
    #[cfg(windows)]
    {
        let mut limits = win32job::ExtendedLimitInfo::new();
        limits.limit_kill_on_job_close();
        // What the daemon opens for the user (a folder in Explorer) breaks away from the job
        // with `CREATE_BREAKAWAY_FROM_JOB` and outlives the daemon; everything else stays in.
        limits.limit_breakaway_ok();
        match win32job::Job::create_with_limit_info(&limits)
            .and_then(|job| job.assign_current_process().map(|()| job))
        {
            // Closing the job is what ends the children: keep it open until the process ends.
            Ok(job) => std::mem::forget(job),
            Err(error) => {
                tracing::warn!(%error, "could not tie the daemon's children to it");
            }
        }
    }
}

/// How long a daemon started with `--exit-when-idle[=SECONDS]` waits with no client and no work
/// before it exits (the default is 10 seconds); `None` for a daemon that runs until stopped.
fn exit_when_idle(args: impl IntoIterator<Item = String>) -> anyhow::Result<Option<Duration>> {
    let mut grace = None;
    for arg in args {
        let seconds = match arg.strip_prefix("--exit-when-idle") {
            Some("") => {
                grace = Some(IDLE_GRACE);
                continue;
            }
            Some(rest) => rest.strip_prefix('='),
            None => None,
        };
        let Some(seconds) = seconds else {
            tracing::warn!(%arg, "ignoring an argument imperium-core does not take");
            continue;
        };
        let seconds: u64 = seconds
            .parse()
            .with_context(|| format!("{arg}: the grace period is a whole number of seconds"))?;
        grace = Some(Duration::from_secs(seconds.max(1)));
    }
    Ok(grace)
}

fn acquire_single_instance_lock(paths: &Paths) -> anyhow::Result<File> {
    let path = paths.daemon_lock_file();
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("could not open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => bail!("imperium-core is already running for this user"),
        Err(TryLockError::Error(error)) => {
            Err(error).with_context(|| format!("could not lock {}", path.display()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> anyhow::Result<Option<Duration>> {
        exit_when_idle(args.iter().map(ToString::to_string))
    }

    #[test]
    fn a_daemon_runs_until_stopped_unless_asked_to_exit_when_idle() {
        assert_eq!(parse(&[]).unwrap(), None);
        assert_eq!(
            parse(&["--exit-when-idle"]).unwrap(),
            Some(Duration::from_secs(10))
        );
        assert_eq!(
            parse(&["--exit-when-idle=30"]).unwrap(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            parse(&["--exit-when-idle=0"]).unwrap(),
            Some(Duration::from_secs(1)),
            "a grace period is at least a second"
        );
        assert!(parse(&["--exit-when-idle=soon"]).is_err());
    }
}
