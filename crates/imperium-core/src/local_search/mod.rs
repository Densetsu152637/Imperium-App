//! The managed local SearXNG, run by the daemon: the search provider `local`.
//!
//! The first search that reaches the provider starts the server the user installed
//! (`imperium_local::searxng_env`); searches that arrive meanwhile wait for that one start. It
//! runs in a cap unit of the `search` class, stops when it is not used, and starts again at the
//! next search. One that keeps failing is left alone after [`MAX_FAILURES`] times.
//!
//! **The token.** The server listens on loopback and answers a search only with the token of this
//! launch, which it gets in its environment. The port is chosen here and bound by the server a
//! moment later, so another program could take it in between, answer `/healthz` and wait for the
//! token. Another program can also join the port later, or take it over when the server's worker is
//! gone. So once `/healthz` answers, and again before every search is given the token, the operating
//! system's socket table must say that every listener on the port belongs to the process started
//! here or to a descendant of it ([`port`]). Whatever cannot be established is a refusal. Between
//! that check and the search's connection a very small gap remains.
//!
//! **Leftovers.** A daemon that is killed cannot stop its server (on Unix a child outlives its
//! parent), so each launch is written to `run/instance.json` and the next daemon stops what is
//! left. It stops a process only when its id, its start time, the launch id and the launcher's
//! absolute path in its command line are all the recorded ones; never by name.
//!
//! **Settings.** `[web.local]` is read when the server starts. When a search finds that it changed,
//! the server is started again with it. Engines that refused searches are left out until their
//! pause is over ([`suspensions`]). What the user does with the install is in [`manage`].

mod command;
mod manage;
mod port;
mod processes;
mod suspensions;

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use imperium_config::LocalSearchSettings;
use imperium_local::searxng_env::{self, LocalSettings, Managed};
use imperium_protocol::methods::LocalSearchJob;
use imperium_tools::{CapScope, Ended, SPAWNED_MARK, SpawnIo, Supervised};
use imperium_web::{LocalEndpoint, LocalEndpointFuture, LocalInstance, WebError};
use tokio::process::Command;
use tokio::sync::watch;

pub(crate) use self::manage::Action;

use self::command::{
    child_env, command_line, ended_text, free_port, random_hex, run_spec, says_address_in_use,
};
use self::manage::{Installer, install_from_network};
use self::port::{PortUse, is_listened_on, port_use};
use self::processes::{Instance, Member, end_members, instance_path, sweep, tree};
use self::suspensions::Suspensions;
use crate::DaemonState;

/// Ports tried before a start gives up.
const PORT_TRIES: usize = 3;
/// Failures within [`Timings::window`] after which the server is not started again.
const MAX_FAILURES: usize = 3;
/// How often a starting server is asked whether it is healthy.
const HEALTH_POLL: Duration = Duration::from_millis(250);
/// Longest wait for one answer of a starting server: its first request loads SearXNG.
const HEALTH_ANSWER: Duration = Duration::from_secs(10);
/// Longest wait for a stopped server to end.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// Longest wait for the server to say which engines are paused. It asks no engine for that.
const SUSPENSIONS_ANSWER: Duration = Duration::from_secs(1);
/// The largest such answer that is read.
const SUSPENSIONS_BYTES: usize = 64 * 1024;
/// How much of the end of the log an error shows.
const TAIL_BYTES: u64 = 16 * 1024;
const TAIL_LINES: usize = 12;

const NOT_INSTALLED: &str = "local search is not installed, so this search did not run: do not \
    retry it. Ask the user to install it, or to choose another search provider in Settings, \
    Web and search";
const SQUATTED: &str = "another program is listening on the port local search chose, so the \
    server was stopped and this search was not sent; the next search tries another port";
const STOPPING: &str = "the daemon is stopping";

/// How long things may take.
#[derive(Debug, Clone, Copy)]
struct Timings {
    /// From the start to the first healthy answer, the first time and after that.
    first_start: Duration,
    start: Duration,
    /// Without a search for this long the server stops; zero keeps it running.
    idle: Duration,
    /// [`MAX_FAILURES`] within this long stop further starts.
    window: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            first_start: Duration::from_secs(60),
            start: Duration::from_secs(20),
            idle: Duration::from_secs(30 * 60),
            window: Duration::from_secs(10 * 60),
        }
    }
}

type PickPort = Box<dyn Fn() -> Result<u16, String> + Send + Sync>;
/// A program, the arguments before the server's own, and more environment.
type StandIn = (PathBuf, Vec<OsString>, Vec<(String, String)>);

/// What a test replaces.
struct Setup {
    timings: Timings,
    pick_port: PickPort,
    /// Run in place of the install's Python.
    stand_in: Option<StandIn>,
    /// Downloads and installs what the user approved.
    install: Installer,
}

impl Default for Setup {
    fn default() -> Self {
        Setup {
            timings: Timings::default(),
            pick_port: Box::new(free_port),
            stand_in: None,
            install: Box::new(install_from_network),
        }
    }
}

/// The search server of one data folder.
pub(crate) struct LocalSearch {
    data_dir: PathBuf,
    setup: Setup,
    /// Asks a starting server for its health. It never uses a proxy.
    http: Result<reqwest::Client, String>,
    /// Held across a start, so searches that arrive meanwhile wait for it.
    state: tokio::sync::Mutex<State>,
    /// Set once, when the daemon stops: a start in progress gives up.
    closing: watch::Sender<bool>,
    /// `[web.local]` as the daemon has it now; `None` until it said.
    wanted: Mutex<Option<LocalSearchSettings>>,
    /// The latest install or update.
    job: Mutex<Option<LocalSearchJob>>,
    /// Held while the install on disk is changed, so only one change runs at a time.
    working: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for LocalSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalSearch")
            .field("data_dir", &self.data_dir)
            .finish_non_exhaustive()
    }
}

#[derive(Default)]
struct State {
    running: Option<Running>,
    /// A server was healthy before, so its files are warm.
    warmed: bool,
    failures: Failures,
    /// The install that is not started again, and what to say about it.
    given_up: Option<(String, String)>,
    /// Why the server failed last; `None` once it was healthy again.
    last_failure: Option<String>,
}

impl State {
    /// Forgets the failures: the user changed the install, or asked for another try.
    fn forgive(&mut self) {
        self.failures = Failures::default();
        self.given_up = None;
        self.last_failure = None;
    }
}

/// A healthy server that owned its port when it was last asked for.
struct Running {
    process: Supervised,
    port: u16,
    /// The server, first, and its descendants as they were when it was last asked for.
    members: Vec<Member>,
    commit: String,
    /// The settings it was started with.
    wanted: LocalSearchSettings,
    launch_id: String,
    endpoint: LocalEndpoint,
    last_used: Instant,
}

/// When the last failures were.
#[derive(Debug, Default)]
struct Failures(VecDeque<Instant>);

impl Failures {
    /// Notes a failure at `now`; whether it was the last one allowed within `window`.
    fn note(&mut self, now: Instant, window: Duration) -> bool {
        self.0
            .retain(|at| now.saturating_duration_since(*at) < window);
        self.0.push_back(now);
        self.0.len() >= MAX_FAILURES
    }
}

/// Why a start gave no server.
#[derive(Debug)]
enum NotStarted {
    /// The port was taken before the server bound it.
    PortTaken,
    /// Something else answers on the port.
    Squatted,
    Closing,
    Failed(String),
}

/// Why a server did not become healthy.
enum Unhealthy {
    Ended(Ended),
    /// Another program listens on the port, and what answered was no healthy server.
    PortTaken,
    Late,
    Closing,
}

// ---- the daemon's handle ----------------------------------------------------------------------

/// The provider's view of a [`LocalSearch`].
#[derive(Debug)]
struct Handle(Arc<LocalSearch>);

impl LocalInstance for Handle {
    fn endpoint(&self) -> LocalEndpointFuture<'_> {
        let search = Arc::clone(&self.0);
        Box::pin(async move {
            // On a task of its own: a search the user stops does not leave half a start behind.
            tokio::spawn(async move { search.endpoint().await })
                .await
                .unwrap_or_else(|_| Err("local search failed inside the daemon".into()))
                .map_err(WebError::Http)
        })
    }
}

impl DaemonState {
    /// The search server of this daemon, for the provider `local`. Asking for it starts nothing.
    pub(crate) fn local_search(&self) -> Arc<dyn LocalInstance> {
        Arc::new(Handle(self.managed_search()))
    }

    /// The one [`LocalSearch`] of this daemon, with the daemon's settings as they are now.
    fn managed_search(&self) -> Arc<LocalSearch> {
        let search = LocalSearch::of(self.data_dir());
        search.configure(self.settings().web.local.clone());
        search
    }

    /// Tells local search that `[web.local]` changed: the next search uses it.
    pub(crate) fn local_search_settings_changed(&self) {
        self.managed_search();
    }

    /// Stops the search server an earlier daemon that was killed left running, if there is one.
    pub fn sweep_local_search(&self) {
        LocalSearch::of(self.data_dir());
    }

    /// Stops the search server: the daemon is shutting down. None starts after this.
    pub async fn stop_local_search(&self) {
        LocalSearch::of(self.data_dir()).shutdown().await;
    }
}

impl LocalSearch {
    /// The one [`LocalSearch`] of `data_dir` in this process. The first call sweeps what an
    /// earlier daemon left, before anything here can start.
    fn of(data_dir: &Path) -> Arc<Self> {
        static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<LocalSearch>>>> = OnceLock::new();
        let data_dir = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let mut all = ALL
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Arc::clone(all.entry(data_dir).or_insert_with_key(|data_dir| {
            sweep(data_dir);
            Arc::new(LocalSearch::new(data_dir.clone(), Setup::default()))
        }))
    }

    /// `data_dir` is absolute: the launcher's path in the command line comes from it.
    fn new(data_dir: PathBuf, setup: Setup) -> Self {
        LocalSearch {
            data_dir,
            setup,
            http: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| error.to_string()),
            state: tokio::sync::Mutex::default(),
            closing: watch::Sender::new(false),
            wanted: Mutex::default(),
            job: Mutex::default(),
            working: Arc::default(),
        }
    }

    fn configure(&self, settings: LocalSearchSettings) {
        *self.wanted.lock().unwrap_or_else(PoisonError::into_inner) = Some(settings);
    }

    /// The settings a server started now gets.
    fn wanted(&self) -> LocalSearchSettings {
        self.wanted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .unwrap_or_default()
    }

    /// How long the server may go unused; zero keeps it running.
    fn idle(&self) -> Duration {
        self.wanted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map_or(self.setup.timings.idle, |wanted| {
                Duration::from_secs(wanted.idle_stop_s)
            })
    }

    // ---- the life of the server ---------------------------------------------------------------

    /// Where the server answers; starts it when it does not run.
    async fn endpoint(self: &Arc<Self>) -> Result<LocalEndpoint, String> {
        let mut state = self.state.lock().await;
        if *self.closing.borrow() {
            return Err(STOPPING.into());
        }
        let installed = searxng_env::managed(&self.data_dir);
        if let Some(running) = state.running.take()
            && let Some(endpoint) = self.reuse(&mut state, running, installed.as_ref()).await?
        {
            return Ok(endpoint);
        }
        let Some(installed) = installed else {
            return Err(NOT_INSTALLED.into());
        };
        if let Some((commit, message)) = &state.given_up {
            if *commit == installed.commit {
                return Err(message.clone());
            }
            state.forgive();
        }
        let now = imperium_api::time::unix_ms();
        let paused = suspensions::read(&self.data_dir, now);
        let on = self.wanted().usable_engines();
        if let Some(message) = suspensions::all_paused(&on, &paused, now) {
            return Err(message);
        }
        let limit = if state.warmed {
            self.setup.timings.start
        } else {
            self.setup.timings.first_start
        };
        match self.start(&installed, limit).await {
            Ok(running) => {
                let endpoint = running.endpoint.clone();
                self.watch_idle(running.launch_id.clone());
                state.warmed = true;
                state.last_failure = None;
                state.running = Some(running);
                Ok(endpoint)
            }
            Err(NotStarted::Squatted) => Err(SQUATTED.into()),
            Err(NotStarted::Closing) => Err(STOPPING.into()),
            Err(NotStarted::PortTaken) => Err(format!(
                "local search could not start: {PORT_TRIES} ports in a row were taken by other \
                 programs"
            )),
            Err(NotStarted::Failed(why)) => {
                tracing::warn!("local search could not start: {why}");
                self.note_failure(&mut state, installed.commit, &why);
                Err(match &state.given_up {
                    Some((_, message)) => message.clone(),
                    None => format!("local search could not start: {why}"),
                })
            }
        }
    }

    /// The endpoint of `running`, which it puts back into `state`, when the server still runs and
    /// still is the only one on its port. Otherwise it is stopped: `None` when another may start
    /// now, an error when another program is on its port.
    async fn reuse(
        &self,
        state: &mut State,
        mut running: Running,
        installed: Option<&Managed>,
    ) -> Result<Option<LocalEndpoint>, String> {
        let mut ended = running.process.ended();
        if ended.is_none() {
            if installed.is_none_or(|record| record.commit != running.commit)
                || running.wanted != self.wanted()
            {
                // Removed, or another install or other settings are in use now.
                self.retire(running).await;
                return Ok(None);
            }
            match who_listens(running.port, running.members.first()).await {
                PortUse::Own(members) => {
                    running.members = members;
                    self.remember_suspensions(&running.endpoint).await;
                    running.last_used = Instant::now();
                    let endpoint = running.endpoint.clone();
                    state.running = Some(running);
                    return Ok(Some(endpoint));
                }
                PortUse::Foreign | PortUse::Unknown => {
                    tracing::warn!(
                        port = running.port,
                        "local search: its port is not its own any more; stopping it"
                    );
                    self.stop(running).await;
                    return Err(SQUATTED.into());
                }
                // Its worker is gone, and the server itself usually ends a moment later.
                PortUse::NotHeld => ended = running.process.ended_within(HEALTH_POLL).await,
            }
        }
        let how = ended
            .as_ref()
            .map_or_else(|| "it stopped listening on its port".into(), ended_text);
        let why = format!("{how}{}", self.log_tail());
        let commit = running.commit.clone();
        self.stop(running).await;
        tracing::warn!("local search ended by itself: {why}");
        // One that was stopped (low memory, say) did not fail.
        if ended != Some(Ended::Stopped) {
            self.note_failure(state, commit, &why);
        }
        Ok(None)
    }

    /// Counts a failure of the install `commit`; the last one allowed stops further starts.
    fn note_failure(&self, state: &mut State, commit: String, why: &str) {
        let window = self.setup.timings.window;
        state.last_failure = Some(format!("local search failed: {why}"));
        if state.failures.note(Instant::now(), window) {
            let message = format!(
                "local search failed {MAX_FAILURES} times within {} minutes, so it is not started \
                 again until Imperium restarts: {why}",
                window.as_secs() / 60
            );
            state.given_up = Some((commit, message));
        }
    }

    /// Starts the install `installed` on a free port, trying again on another when a port was
    /// taken meanwhile.
    async fn start(&self, installed: &Managed, limit: Duration) -> Result<Running, NotStarted> {
        if installed.mode != "native" {
            return Err(NotStarted::Failed(format!(
                "this Imperium does not run an install of the kind {:?}",
                installed.mode
            )));
        }
        // What runs is always this Imperium's own launcher, also after an update.
        searxng_env::refresh_launcher(&self.data_dir, &installed.commit).map_err(|error| {
            NotStarted::Failed(format!("the launcher could not be written: {error}"))
        })?;
        for _ in 0..PORT_TRIES {
            let port = (self.setup.pick_port)().map_err(NotStarted::Failed)?;
            match self.launch(installed, port, limit).await {
                Err(NotStarted::PortTaken) => {
                    tracing::info!(port, "local search: the port was taken; trying another");
                }
                other => return other,
            }
        }
        Err(NotStarted::PortTaken)
    }

    /// Starts the server on `port`, waits until it is healthy and checks that the port is its
    /// own. On any failure nothing is left running.
    async fn launch(
        &self,
        installed: &Managed,
        port: u16,
        limit: Duration,
    ) -> Result<Running, NotStarted> {
        let http = self
            .http
            .as_ref()
            .map_err(|error| NotStarted::Failed(error.clone()))?;
        let token = random_hex(32).map_err(NotStarted::Failed)?;
        let launch_id = random_hex(16).map_err(NotStarted::Failed)?;
        let wanted = self.wanted();
        let process = self
            .spawn(installed, &wanted, port, &token, &launch_id)
            .map_err(NotStarted::Failed)?;
        let pid = process.id();
        let root = match pid {
            Some(pid) => {
                let (launch_id, commit) = (launch_id.clone(), installed.commit.clone());
                let data_dir = self.data_dir.clone();
                blocking(move || {
                    let root = Member::now(pid)?;
                    Instance {
                        pid,
                        started: root.started.clone(),
                        launch_id,
                        commit,
                        port,
                    }
                    .write(&data_dir);
                    Some(root)
                })
                .await
                .flatten()
            }
            None => None,
        };
        let healthy = self
            .wait_healthy(http, &process, root.as_ref(), port, limit)
            .await;
        let ended = matches!(healthy, Err(Unhealthy::Ended(_)));
        let mut refusal = match healthy {
            Ok(()) => match who_listens(port, root.as_ref()).await {
                PortUse::Own(members) => {
                    tracing::info!(port, "local search is running");
                    return Ok(Running {
                        process,
                        port,
                        members,
                        commit: installed.commit.clone(),
                        wanted,
                        launch_id,
                        endpoint: LocalEndpoint {
                            base_url: format!("http://127.0.0.1:{port}"),
                            token,
                        },
                        last_used: Instant::now(),
                    });
                }
                PortUse::NotHeld | PortUse::Foreign | PortUse::Unknown => NotStarted::Squatted,
            },
            Err(Unhealthy::PortTaken) => NotStarted::PortTaken,
            Err(Unhealthy::Closing) => NotStarted::Closing,
            Err(Unhealthy::Late) => NotStarted::Failed(format!(
                "it did not answer within {} s{}",
                limit.as_secs(),
                self.log_tail()
            )),
            Err(Unhealthy::Ended(ended)) => {
                let tail = self.log_tail();
                if says_address_in_use(&tail) {
                    NotStarted::PortTaken
                } else {
                    NotStarted::Failed(format!("{} before it answered{tail}", ended_text(&ended)))
                }
            }
        };
        self.end(process, root.into_iter().collect()).await;
        // Nothing of the server is left, so whoever listens on the port now took it.
        if ended && blocking(move || is_listened_on(port)).await == Some(true) {
            refusal = NotStarted::PortTaken;
        }
        Err(refusal)
    }

    /// Starts the process, in its cap unit, with its output in the log.
    fn spawn(
        &self,
        installed: &Managed,
        wanted: &LocalSearchSettings,
        port: u16,
        token: &str,
        launch_id: &str,
    ) -> Result<Supervised, String> {
        let run_dir = searxng_env::run_dir(&self.data_dir);
        let settings = run_dir.join("settings.yml");
        let paused = suspensions::read(&self.data_dir, imperium_api::time::unix_ms());
        let text = generated(wanted, &paused, port).yaml()?;
        let log = self.log_path();
        for folder in [Some(run_dir.as_path()), log.parent()]
            .into_iter()
            .flatten()
        {
            std::fs::create_dir_all(folder).map_err(|error| io_error(folder, error))?;
        }
        std::fs::write(&settings, text).map_err(|error| io_error(&settings, error))?;
        let output = std::fs::File::create(&log).map_err(|error| io_error(&log, error))?;
        let errors = output.try_clone().map_err(|error| io_error(&log, error))?;

        let (python, args) = command_line(&self.data_dir, installed, port, launch_id);
        let (program, before, extra) = match &self.setup.stand_in {
            Some((program, before, extra)) => (program.clone(), before.clone(), extra.clone()),
            None => (python, Vec::new(), Vec::new()),
        };
        let mut command = Command::new(program);
        command
            .args(before)
            .args(args)
            .current_dir(&run_dir)
            .env_clear()
            .envs(child_env(std::env::vars()))
            .envs(extra)
            .env("SEARXNG_SETTINGS_PATH", &settings)
            .env("SEARXNG_SECRET", random_hex(32)?)
            .env("IMPERIUM_SEARCH_TOKEN", token)
            .env(SPAWNED_MARK, "1");
        // No console window, also when it runs in no unit (`limits.mode = "off"`).
        #[cfg(windows)]
        command.creation_flags(0x0800_0000);
        let io = SpawnIo::new(Stdio::null(), Stdio::from(output), Stdio::from(errors));
        imperium_tools::start_supervised(command, run_spec(&CapScope::default()), io)
            .map(|started| started.process)
            .map_err(|error| error.to_string())
    }

    /// Waits until `/healthz` answers on `port`. It carries no token: who answers is not known.
    /// A bind beside another program can succeed (both pinned servers allow it on Windows), so
    /// when anything but a healthy answer comes, the system is asked who listens.
    async fn wait_healthy(
        &self,
        http: &reqwest::Client,
        process: &Supervised,
        root: Option<&Member>,
        port: u16,
        limit: Duration,
    ) -> Result<(), Unhealthy> {
        let taken = move || async move { who_listens(port, root).await == PortUse::Foreign };
        let begun = Instant::now();
        let url = format!("http://127.0.0.1:{port}/healthz");
        let end = process.watch();
        loop {
            let left = limit.saturating_sub(begun.elapsed());
            if left.is_zero() {
                return Err(if taken().await {
                    Unhealthy::PortTaken
                } else {
                    Unhealthy::Late
                });
            }
            let within = left.min(HEALTH_ANSWER);
            let closing = async {
                let mut closing = self.closing.subscribe();
                let _ = closing.wait_for(|closing| *closing).await;
            };
            let refused = tokio::select! {
                () = closing => return Err(Unhealthy::Closing),
                Some(ended) = end.ended_within(within) => return Err(Unhealthy::Ended(ended)),
                answer = tokio::time::timeout(within, http.get(&url).send()) => {
                    if matches!(&answer, Ok(Ok(answer)) if answer.status().as_u16() == 200) {
                        return Ok(());
                    }
                    matches!(answer, Ok(Err(error)) if error.is_connect())
                }
            };
            // A refused connection is the usual one while the server loads: nobody listens yet.
            if !refused && taken().await {
                return Err(Unhealthy::PortTaken);
            }
            if let Some(ended) = end.ended_within(HEALTH_POLL).await {
                return Err(Unhealthy::Ended(ended));
            }
        }
    }

    /// Asks the server which engines are paused, and keeps the answer. `endpoint` was just found
    /// to be the server's own.
    async fn remember_suspensions(&self, endpoint: &LocalEndpoint) {
        let Ok(http) = &self.http else { return };
        let ask = async {
            let answer = http
                .get(format!("{}/imperium/suspensions", endpoint.base_url))
                .header("X-Imperium-Search-Token", &endpoint.token)
                .send()
                .await
                .ok()?;
            let length = usize::try_from(answer.content_length()?).ok()?;
            if answer.status().as_u16() != 200 || length > SUSPENSIONS_BYTES {
                return None;
            }
            serde_json::from_slice::<serde_json::Value>(&answer.bytes().await.ok()?).ok()
        };
        let Ok(Some(body)) = tokio::time::timeout(SUSPENSIONS_ANSWER, ask).await else {
            tracing::debug!("local search did not say which engines are paused");
            return;
        };
        let now = imperium_api::time::unix_ms();
        if let Err(error) =
            suspensions::keep(&self.data_dir, suspensions::reported(&body, now), now)
        {
            tracing::warn!("local search: the paused engines could not be written down: {error}");
        }
    }

    /// [`Self::remember_suspensions`] of a server whose port was not checked yet.
    async fn ask_suspensions(&self, running: &Running) {
        let owner = who_listens(running.port, running.members.first()).await;
        if running.process.ended().is_none() && matches!(owner, PortUse::Own(_)) {
            self.remember_suspensions(&running.endpoint).await;
        }
    }

    /// Stops a server that is well but not needed, keeping what it knows about its engines.
    async fn retire(&self, running: Running) {
        self.ask_suspensions(&running).await;
        self.stop(running).await;
    }

    /// Stops a running server with everything it started.
    async fn stop(&self, running: Running) {
        self.end(running.process, running.members).await;
    }

    /// Stops `process` and everything it started: its descendants now, and those of `members`
    /// (the process itself first) that still run.
    async fn end(&self, process: Supervised, members: Vec<Member>) {
        let all = blocking(move || {
            let mut all = members.first().map(tree).unwrap_or_default();
            all.extend(members);
            all
        })
        .await
        .unwrap_or_default();
        process.stop();
        if process.ended_within(STOP_WAIT).await.is_none() {
            tracing::warn!("local search did not end in time");
        }
        // Its unit stops the whole tree; without one only the server itself was stopped.
        let record = instance_path(&self.data_dir);
        blocking(move || {
            end_members(&all);
            let _ = std::fs::remove_file(record);
        })
        .await;
    }

    /// Stops the launch `launch_id` once no search used it for the idle time.
    fn watch_idle(self: &Arc<Self>, launch_id: String) {
        let idle = self.idle();
        if idle.is_zero() {
            return;
        }
        let this = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut wait = idle;
            loop {
                tokio::time::sleep(wait).await;
                let Some(this) = this.upgrade() else { return };
                match this.stop_if_idle(&launch_id, idle).await {
                    Some(left) => wait = left,
                    None => return,
                }
            }
        });
    }

    /// How long the launch `launch_id` may still go unused; `None` when it is over, or was
    /// stopped here.
    async fn stop_if_idle(&self, launch_id: &str, idle: Duration) -> Option<Duration> {
        let mut state = self.state.lock().await;
        let running = state
            .running
            .take_if(|running| running.launch_id == launch_id)?;
        let left = idle.saturating_sub(running.last_used.elapsed());
        // One that ended by itself is the next search's to report.
        let over = running.process.ended().is_some();
        if over || !left.is_zero() {
            state.running = Some(running);
            return (!over).then_some(left);
        }
        tracing::info!("local search was not used for a while; stopping it");
        self.retire(running).await;
        None
    }

    /// Stops the server for good; a start in progress gives up.
    async fn shutdown(&self) {
        self.closing.send_replace(true);
        let running = self.state.lock().await.running.take();
        if let Some(running) = running {
            self.retire(running).await;
        }
    }

    // ---- the log ------------------------------------------------------------------------------

    fn log_path(&self) -> PathBuf {
        self.data_dir.join("logs").join("searxng.log")
    }

    /// The last lines of the server's log, after `: `; empty when it wrote nothing.
    fn log_tail(&self) -> String {
        let read = || -> std::io::Result<Vec<u8>> {
            let mut file = std::fs::File::open(self.log_path())?;
            let length = file.metadata()?.len();
            file.seek(SeekFrom::Start(length.saturating_sub(TAIL_BYTES)))?;
            let mut bytes = Vec::new();
            file.take(TAIL_BYTES).read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        let bytes = read().unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.trim().lines().collect();
        let last = lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n");
        if last.is_empty() {
            String::new()
        } else {
            format!(": {}", imperium_local::vllm_env::redact(&last))
        }
    }
}

/// What the settings file is generated from: the engines that are on and not paused.
fn generated(wanted: &LocalSearchSettings, paused: &Suspensions, port: u16) -> LocalSettings {
    let mut engines = wanted.usable_engines();
    engines.retain(|name| !paused.contains_key(name));
    LocalSettings {
        engines,
        port,
        safe_search: match wanted.safe_search.as_str() {
            "strict" => 2,
            "moderate" => 1,
            _ => 0,
        },
        // Loading keeps it within 1 to 30.
        timeout_s: f64::from(u32::try_from(wanted.timeout_s).unwrap_or(3)),
    }
}

fn io_error(path: &Path, error: std::io::Error) -> String {
    format!("{}: {error}", path.display())
}

/// Runs `work` on a thread that may block; `None` only when it panicked or the daemon is going.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(work).await.ok()
}

/// [`port_use`] of the server `root`. [`PortUse::Unknown`] when it could not be established,
/// also when the server's process was never seen.
async fn who_listens(port: u16, root: Option<&Member>) -> PortUse {
    let Some(root) = root.cloned() else {
        return PortUse::Unknown;
    };
    blocking(move || port_use(port, &root))
        .await
        .unwrap_or(PortUse::Unknown)
}

#[cfg(test)]
mod tests;
