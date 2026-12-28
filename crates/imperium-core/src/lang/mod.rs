//! The language host: one server per project and language, started only in a trusted project,
//! capped as class `lsp`, at the strictest tier of the project's sessions. What a server says is
//! untrusted: its edits are held for review and never written.

pub(crate) mod diagnostics;
mod edits;
mod guard;
mod hooks;
mod launch;
pub(crate) mod query;
pub(crate) mod semantic;

#[cfg(test)]
pub(crate) use guard::FILE as APPROVALS_FILE;
pub(crate) use hooks::{approve_program, consent, keep_paused, resume, set_build_code, user_saved};

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use imperium_lsp::discover::{self, Server};
use imperium_lsp::{Client, Diagnostic, Event, HeldEdit};
use imperium_protocol::jsonrpc::Notification;
use imperium_protocol::methods::*;
use imperium_tools::{
    CapClass, CapScope, Ended, GrantedPath, RunSpec, Sandbox, SpawnIo, Supervised,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::DaemonState;

const IDLE: Duration = Duration::from_secs(600);
const CRASH_WINDOW: Duration = Duration::from_secs(600);
const CRASHES: usize = 3;
const HELD: usize = 10;
const TICK: Duration = Duration::from_secs(5);
/// How long after the user ran an action a server may take the focus.
const ACTED: Duration = Duration::from_secs(5);

/// A project folder and a server id.
type Key = (PathBuf, String);

#[derive(Clone)]
struct Doc {
    language: String,
    text: String,
    /// The app's version of this text.
    version: u64,
    tabs: u32,
}

struct Running {
    /// Tells this server from an earlier or later one under the same key.
    instance: u64,
    client: Client,
    process: Supervised,
    tier: u8,
    used: Instant,
    docs: HashMap<PathBuf, Doc>,
    held: VecDeque<HeldEdit>,
    actions: Vec<Value>,
    acted: Option<Instant>,
    /// The names of the server's semantic tokens, when it offers them.
    legend: Option<semantic::Legend>,
    /// The last list each server published for a file, and whether it is stale.
    problems: HashMap<PathBuf, (Vec<LangDiagnostic>, bool)>,
}

static INSTANCES: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Inner {
    running: HashMap<Key, Running>,
    /// When a cap or a crash ended a server, and what it said last.
    crashes: HashMap<Key, (Vec<Instant>, String)>,
    failures: HashMap<Key, (LangServerState, String)>,
    ticking: bool,
    /// The buffers of stopped servers, kept for their next start.
    parked: HashMap<Key, HashMap<PathBuf, Doc>>,
    /// The folders of agent commands that are running.
    commands: Vec<PathBuf>,
    /// The folders of background commands that are running, one entry a command.
    background: Vec<PathBuf>,
    hooked: bool,
    /// When a request last swept each project.
    swept: HashMap<PathBuf, Instant>,
    /// The parked servers that the idle rule or the server limit stopped. A command does not
    /// start these again; using one of their files does.
    resting: std::collections::HashSet<Key>,
    /// The parked servers that are being started again.
    waking: std::collections::HashSet<Key>,
    /// The diagnostics tool can read this daemon's servers.
    diagnosable: bool,
}

#[derive(Default)]
pub(crate) struct LangHost {
    inner: Mutex<Inner>,
    /// One start at a time, so two tabs cannot start two servers.
    starting: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for LangHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LangHost").finish_non_exhaustive()
    }
}

impl LangHost {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The least recently used servers to stop so that one more fits under `max`.
fn over_limit(mut used: Vec<(Key, Instant)>, max: usize) -> Vec<Key> {
    used.sort_by_key(|entry| entry.1);
    let extra = (used.len() + 1).saturating_sub(max.max(1));
    used.into_iter().take(extra).map(|entry| entry.0).collect()
}

/// Whether [`reap`] leaves a live server where it is.
fn stays(
    allowed: &Result<(u8, Sandbox), (LangServerState, String)>,
    stricter: bool,
    idle: bool,
) -> bool {
    // Refused only because a command runs: the server is frozen until it ends, not stopped.
    let held = matches!(allowed, Err((LangServerState::Stopped, _)));
    held || (allowed.is_ok() && !stricter && !idle)
}

/// The wait before a restart, or `None` when the server stays paused.
fn backoff(crashes: usize) -> Option<Duration> {
    (crashes < CRASHES).then(|| Duration::from_secs(if crashes <= 1 { 1 } else { 5 }))
}

/// Whether `server` may run for `root` now, and how.
fn gate(
    state: &DaemonState,
    root: &Path,
    server: &str,
) -> Result<(u8, Sandbox), (LangServerState, String)> {
    let settings = state.settings();
    let lang = &settings.editor.lang;
    let off = lang
        .servers
        .get(server)
        .is_some_and(|server| server.enabled == Some(false));
    if !lang.enabled || off {
        return Err((
            LangServerState::Disabled,
            "turned off in the settings".into(),
        ));
    }
    if !crate::project_trust::lang_consent(state.paths(), &settings, root) {
        return Err((
            LangServerState::Untrusted,
            "trust this project to start language servers".into(),
        ));
    }
    let data = state.paths().data_dir();
    let why = |why: String| (LangServerState::Unsupported, why);
    if guard::denied(data, root, server).map_err(why)? {
        return Err((
            LangServerState::Disabled,
            "you turned this server off for the project".into(),
        ));
    }
    if let Some(paused) = guard::paused(data, root).map_err(why)? {
        return Err((LangServerState::Paused, paused.reason));
    }
    if hooks::commanding(state, root) && hooks::runs_project_code(data, root, server) {
        return Err((
            LangServerState::Stopped,
            "waiting for an agent's command to end".into(),
        ));
    }
    let runtime = state
        .lang_runtime(root)
        .map_err(|why| (LangServerState::Unsupported, why))?;
    let key = (root.to_path_buf(), server.to_owned());
    if let Some((times, last)) = state.lang.lock().crashes.get(&key)
        && times
            .iter()
            .filter(|at| at.elapsed() < CRASH_WINDOW)
            .count()
            >= CRASHES
    {
        return Err((LangServerState::Paused, last.clone()));
    }
    Ok((runtime.tier, runtime.sandbox))
}

fn stop(running: Running) {
    tokio::spawn(async move {
        running.client.shutdown().await;
        let _ = running.process.ended_within(Duration::from_secs(5)).await;
        // Dropping the handle stops whatever is left of the process tree.
        drop(running);
    });
}

/// Stops what may no longer run, and restarts what a cap ended or a stricter session needs.
fn reap(state: &Arc<DaemonState>) {
    let keys: Vec<(Key, u8, Option<Ended>, Instant)> = state
        .lang
        .lock()
        .running
        .iter()
        .map(|(key, running)| {
            (
                key.clone(),
                running.tier,
                running.process.ended(),
                running.used,
            )
        })
        .collect();
    for (key, tier, ended, used) in keys {
        let allowed = gate(state, &key.0, &key.1);
        let stricter = matches!(&allowed, Ok((wanted, _)) if *wanted > tier);
        let idle = used.elapsed() > IDLE;
        if ended.is_none() && stays(&allowed, stricter, idle) {
            continue;
        }
        let mut inner = state.lang.lock();
        let Some(running) = inner.running.remove(&key) else {
            continue;
        };
        let delay = if let Some(ended) = &ended {
            let why = match ended {
                Ended::Limited(text) => format!("{text} (limits.lsp.memory_mb)"),
                _ => "the language server ended".to_owned(),
            };
            let (times, last) = inner.crashes.entry(key.clone()).or_default();
            times.retain(|at| at.elapsed() < CRASH_WINDOW);
            times.push(Instant::now());
            last.clone_from(&why);
            let delay = backoff(times.len());
            let paused = if delay.is_some() {
                LangServerState::Stopped
            } else {
                LangServerState::Paused
            };
            inner.failures.insert(key.clone(), (paused, why));
            delay
        } else {
            stricter.then_some(Duration::ZERO)
        };
        let docs = running.docs.clone();
        // What is not started again keeps its buffers for a later start.
        if delay.is_none() && !docs.is_empty() {
            inner
                .parked
                .entry(key.clone())
                .or_default()
                .extend(docs.clone());
            if idle && allowed.is_ok() && !stricter && ended.is_none() {
                inner.resting.insert(key.clone());
            }
        }
        drop(inner);
        stop(running);
        if let Some(delay) = delay
            && !docs.is_empty()
        {
            restart(Arc::downgrade(state), key, docs, delay);
        }
    }
}

/// Starts the server again after `delay` and reopens what was open.
fn restart(state: Weak<DaemonState>, key: Key, docs: HashMap<PathBuf, Doc>, delay: Duration) {
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        let Some(state) = state.upgrade() else { return };
        let Some(server) = discover::catalog().into_iter().find(|s| s.id == key.1) else {
            return;
        };
        let started = start(&state, &key.0, &server).await.is_ok();
        let mut inner = state.lang.lock();
        match inner.running.get_mut(&key) {
            Some(running) if started => {
                for (path, doc) in docs {
                    for _ in 0..doc.tabs {
                        running.client.open(&path, &doc.language, &doc.text);
                    }
                    running.docs.insert(path, doc);
                }
            }
            _ => inner.parked.entry(key).or_default().extend(docs),
        }
    });
}

fn tick(state: &Arc<DaemonState>) {
    if std::mem::replace(&mut state.lang.lock().ticking, true) {
        return;
    }
    let state = Arc::downgrade(state);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(TICK).await;
            let Some(state) = state.upgrade() else { break };
            reap(&state);
        }
    });
}

async fn start(
    state: &Arc<DaemonState>,
    root: &Path,
    server: &Server,
) -> Result<(), (LangServerState, String)> {
    let _one = state.lang.starting.lock().await;
    let key = (root.to_path_buf(), server.id.clone());
    hooks::sweep(state, root);
    let (tier, sandbox) = gate(state, root, &server.id)?;
    if state.lang.lock().running.contains_key(&key) {
        return Ok(());
    }
    let settings = state.settings();
    let own = settings.editor.lang.servers.get(&server.id);
    let mut server = server.clone();
    if let Some(args) = own.map(|own| &own.args).filter(|args| !args.is_empty()) {
        server.args.clone_from(args);
    }
    let configured = own.and_then(|own| own.command.as_deref()).map(Path::new);
    let data = state.paths().data_dir().to_path_buf();
    let failed = |why: String| (LangServerState::NotInstalled, why);
    // A program inside the project runs only as the bytes the user approved.
    if let Some(program) = configured
        && !discover::runnable(program, root)
        && !guard::approved(&data, root, program)
    {
        return Err((
            LangServerState::NeedsApproval,
            format!(
                "approve {} (sha256 {})",
                program.display(),
                guard::program_hash(&root.join(program))
            ),
        ));
    }
    let approved = configured.is_some_and(|program| guard::approved(&data, root, program));
    // What the server is started over; a later difference pauses it.
    guard::start_baseline(&data, root).map_err(failed)?;
    hooks::register(state);
    let (argv, program_folder) =
        launch::argv(&server, configured, approved, &data.join("lsp-work"), root)
            .await
            .map_err(failed)?;
    let cache = data.join("lsp-cache").join(&server.id);
    std::fs::create_dir_all(&cache).map_err(|_| failed("no cache folder".into()))?;
    let mut command = if tier == 0 {
        let mut command = tokio::process::Command::new(&argv[0]);
        imperium_ipc::close_inherited_on_exec(command.as_std_mut());
        command.args(&argv[1..]);
        command
    } else {
        let read = [GrantedPath {
            path: program_folder,
            writable: false,
        }];
        // Refused rather than run looser.
        sandbox
            .argv_command(&[root, &cache], &read, &argv)
            .map_err(|error| (LangServerState::Unsupported, error.to_string()))?
    };
    command
        .env_clear()
        .envs(launch::environment(root))
        .env("XDG_CACHE_HOME", &cache)
        .current_dir(root);

    let max = usize::try_from(settings.editor.lang.max_servers).unwrap_or(1);
    let evicted: Vec<Running> = {
        let mut inner = state.lang.lock();
        let used = inner
            .running
            .iter()
            .map(|(key, running)| (key.clone(), running.used))
            .collect();
        let mut evicted = Vec::new();
        for key in over_limit(used, max) {
            if let Some(mut running) = inner.running.remove(&key) {
                let docs = std::mem::take(&mut running.docs);
                if !docs.is_empty() {
                    inner.resting.insert(key.clone());
                    inner.parked.entry(key).or_default().extend(docs);
                }
                evicted.push(running);
            }
        }
        evicted
    };
    evicted.into_iter().for_each(stop);

    let label = format!("language server {}", server.id);
    let scope = CapScope::default();
    let run = RunSpec::new(CapClass::Lsp, &label, &scope, None).with_clean_env(true);
    let io = SpawnIo::new(Stdio::piped(), Stdio::piped(), Stdio::null());
    let started = imperium_tools::start_supervised(command, run, io)
        .map_err(|error| failed(format!("could not start {}: {error}", server.id)))?;
    let (Some(stdin), Some(stdout)) = (started.stdin, started.stdout) else {
        return Err(failed("no standard streams".into()));
    };
    let (client, events) = Client::over_stream(stdout, stdin, root);
    let options = initialization_options(&server.id, guard::build_code(&data, root, &server.id));
    let hello = client
        .initialize_held(options)
        .await
        .map_err(|error| failed(error.to_string()))?;
    let instance = INSTANCES.fetch_add(1, Ordering::Relaxed);
    {
        let mut inner = state.lang.lock();
        inner.failures.remove(&key);
        inner.resting.remove(&key);
        inner.running.insert(
            key.clone(),
            Running {
                client,
                process: started.process,
                tier,
                used: Instant::now(),
                docs: HashMap::new(),
                held: VecDeque::new(),
                actions: Vec::new(),
                acted: None,
                legend: semantic::Legend::of(&hello),
                problems: HashMap::new(),
                instance,
            },
        );
    }
    // A change or a command during the start found no server to stop: check again before the
    // server is told to load the project.
    hooks::sweep(state, root);
    if let Err(refused) = gate(state, root, &server.id) {
        // Dropping the handle kills the process tree: an orderly shutdown would leave it running.
        let dropped = state.lang.lock().running.remove(&key);
        drop(dropped);
        return Err(refused);
    }
    // A command that began while the server was starting did not see it.
    hooks::hold_new(state, &key);
    match state.lang.lock().running.get(&key) {
        Some(running) if running.instance == instance => running.client.initialized(),
        _ => return Err(failed("stopped while it was starting".into())),
    }
    listen(Arc::downgrade(state), key, instance, events);
    tick(state);
    Ok(())
}

fn shown(diagnostic: Diagnostic) -> LangDiagnostic {
    LangDiagnostic {
        line: diagnostic.line,
        column: diagnostic.column,
        end_line: diagnostic.end_line,
        end_column: diagnostic.end_column,
        severity: match diagnostic.severity {
            2 => LangSeverity::Warning,
            3 => LangSeverity::Info,
            4 => LangSeverity::Hint,
            _ => LangSeverity::Error,
        },
        message: diagnostic.message,
        source: diagnostic.source,
        code: diagnostic.code,
    }
}

fn notify(method: &str, params: &impl serde::Serialize) {
    if let Ok(params) = serde_json::to_value(params) {
        crate::limits::announce(Notification::new(method, params));
    }
}

fn listen(state: Weak<DaemonState>, key: Key, instance: u64, mut events: UnboundedReceiver<Event>) {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let Some(state) = state.upgrade() else { break };
            let mut inner = state.lang.lock();
            // Only the server these events came from: a replacement under the same key is not
            // stopped or written to by the one before it.
            let Some(running) = inner
                .running
                .get_mut(&key)
                .filter(|running| running.instance == instance)
            else {
                break;
            };
            match event {
                Event::Diagnostics {
                    path,
                    version,
                    stale,
                    diagnostics,
                    dropped,
                } => {
                    let doc = running.docs.get(&path);
                    let event = LangDiagnosticsEvent {
                        version: doc
                            .filter(|_| version.is_some() && !stale)
                            .map(|doc| doc.version),
                        path: path.to_string_lossy().into_owned(),
                        diagnostics: diagnostics.into_iter().map(shown).collect(),
                        stale,
                        dropped,
                    };
                    let kept = (event.diagnostics.clone(), stale);
                    running.problems.insert(path, kept);
                    notify(LANG_DIAGNOSTICS, &event);
                }
                Event::ApplyEdit(edit) => {
                    running.held.push_back(edit);
                    if running.held.len() > HELD {
                        running.held.pop_front();
                    }
                }
                Event::ShowDocument {
                    path,
                    line,
                    take_focus,
                } => {
                    let acted = running.acted.is_some_and(|at| at.elapsed() < ACTED);
                    notify(
                        LANG_SHOW_DOCUMENT,
                        &LangShowDocument {
                            path: path.to_string_lossy().into_owned(),
                            line,
                            take_focus: take_focus && acted,
                        },
                    );
                }
                Event::Closed(why) => {
                    tracing::warn!(server = %key.1, "language server connection ended: {why}");
                    running.process.stop();
                }
            }
        }
    });
}

/// The project root, the file and its server.
fn target(
    state: &DaemonState,
    file: &LangFileParams,
) -> Result<(PathBuf, PathBuf, Option<Server>), String> {
    let root = state.lang_root(
        file.session_id.as_deref(),
        file.environment_id.as_deref(),
        Path::new(&file.path),
    )?;
    let path = root.join(&file.path);
    if !imperium_lsp::inside(&root, &path) {
        return Err("the file is outside the project folder".into());
    }
    let server = discover::server_for(&path);
    hooks::sweep_for_request(state, &root);
    Ok((root, path, server))
}

/// Runs `work` on the file's running server, if there is one.
fn with_running<T>(
    state: &Arc<DaemonState>,
    file: &LangFileParams,
    work: impl FnOnce(&mut Running, &Path) -> T,
) -> Result<Option<T>, String> {
    reap(state);
    let (root, path, server) = target(state, file)?;
    let Some(server) = server else {
        return Ok(None);
    };
    wake(state, &(root.clone(), server.id.clone()), &path);
    let mut inner = state.lang.lock();
    Ok(inner.running.get_mut(&(root, server.id)).map(|running| {
        running.used = Instant::now();
        work(running, &path)
    }))
}

/// Starts a parked server again when one of its open files is used.
fn wake(state: &Arc<DaemonState>, key: &Key, path: &Path) {
    let parked = |inner: &Inner| {
        !inner.running.contains_key(key)
            && !inner.waking.contains(key)
            && inner
                .parked
                .get(key)
                .is_some_and(|docs| docs.contains_key(path))
    };
    if !parked(&state.lang.lock())
        || gate(state, &key.0, &key.1).is_err()
        || tokio::runtime::Handle::try_current().is_err()
    {
        return;
    }
    let Some(server) = discover::catalog().into_iter().find(|s| s.id == key.1) else {
        return;
    };
    state.lang.lock().waking.insert(key.clone());
    let (state, key) = (Arc::clone(state), key.clone());
    tokio::spawn(async move {
        if start(&state, &key.0, &server).await.is_ok() {
            let mut inner = state.lang.lock();
            let inner = &mut *inner;
            if let Some(running) = inner.running.get_mut(&key) {
                for (path, doc) in inner.parked.remove(&key).unwrap_or_default() {
                    for _ in 0..doc.tabs {
                        running.client.open(&path, &doc.language, &doc.text);
                    }
                    running.docs.insert(path, doc);
                }
            }
        } else {
            // Not at every keystroke.
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        state.lang.lock().waking.remove(&key);
    });
}

fn server_status(state: &DaemonState, root: &Path, server: &Server) -> LangServerStatus {
    let allowed = gate(state, root, &server.id);
    let key = (root.to_path_buf(), server.id.clone());
    let inner = state.lang.lock();
    let tier = inner
        .running
        .get(&key)
        .map(|running| u64::from(running.tier));
    let (status, mut detail) = match (tier, allowed) {
        (Some(_), _) => (LangServerState::Running, None),
        (None, Err((status, why))) => (status, Some(why)),
        (None, Ok(_)) => inner
            .failures
            .get(&key)
            .map_or((LangServerState::Stopped, None), |(status, why)| {
                (*status, Some(why.clone()))
            }),
    };
    if status == LangServerState::NotInstalled
        && let Some(install) = &server.install
    {
        detail = Some(format!("not installed; to install it, run: {install}"));
    }
    LangServerStatus {
        server: server.id.clone(),
        language: server.language.clone(),
        state: status,
        detail,
        tier,
    }
}

pub(crate) fn status(
    state: &Arc<DaemonState>,
    params: &LangProjectParams,
) -> Result<LangStatusResult, String> {
    reap(state);
    let root = Path::new(&params.path);
    Ok(LangStatusResult {
        servers: discover::catalog()
            .iter()
            .map(|server| server_status(state, root, server))
            .collect(),
        paused: hooks::paused(state, root),
    })
}

pub(crate) async fn open(
    state: &Arc<DaemonState>,
    params: LangOpenParams,
) -> Result<LangStatusResult, String> {
    reap(state);
    let (root, path, server) = target(state, &params.file)?;
    let Some(server) = server else {
        return Ok(LangStatusResult::default());
    };
    let key = (root.clone(), server.id.clone());
    if let Err(refused) = start(state, &root, &server).await {
        let deferred = matches!(
            refused.0,
            LangServerState::Paused | LangServerState::Stopped
        );
        let mut inner = state.lang.lock();
        if deferred {
            let doc = Doc {
                language: server.language.clone(),
                text: params.text,
                version: params.version,
                tabs: 1,
            };
            inner.parked.entry(key).or_default().insert(path, doc);
        } else {
            inner.failures.insert(key, refused);
        }
    } else if let Some(running) = state.lang.lock().running.get_mut(&key) {
        running.used = Instant::now();
        running.client.open(&path, &server.language, &params.text);
        let doc = running.docs.entry(path).or_insert_with(|| Doc {
            language: server.language.clone(),
            text: String::new(),
            version: 0,
            tabs: 0,
        });
        doc.tabs += 1;
        doc.text = params.text;
        doc.version = params.version;
    }
    Ok(LangStatusResult {
        servers: vec![server_status(state, &root, &server)],
        paused: hooks::paused(state, &root),
    })
}

/// The buffer's text; the same text again means the tab got the focus.
pub(crate) fn change(state: &Arc<DaemonState>, params: LangOpenParams) -> Result<(), String> {
    on_parked(state, &params.file, |docs, path| {
        if let Some(doc) = docs.get_mut(path) {
            doc.version = params.version;
            doc.text.clone_from(&params.text);
        }
    })?;
    with_running(state, &params.file, |running, path| {
        let Some(doc) = running.docs.get_mut(path) else {
            return;
        };
        doc.version = params.version;
        if doc.text == params.text {
            running.client.focus(path);
        } else {
            running.client.change(path, &params.text);
            doc.text = params.text;
        }
    })
    .map(|_| ())
}

pub(crate) fn did_save(state: &Arc<DaemonState>, file: &LangFileParams) -> Result<(), String> {
    // Accepting a saved build file is left to `files.write`, which knows the text the user saved.
    with_running(state, file, |running, path| {
        tracing::debug!(
            watchers = running.client.watching(),
            "didSave forwarded to a language server"
        );
        running.client.did_save(path);
        running.client.file_changed(path, 2);
    })
    .map(|_| ())
}

/// The same file's kept buffers, where its server is stopped.
fn on_parked(
    state: &DaemonState,
    file: &LangFileParams,
    work: impl FnOnce(&mut HashMap<PathBuf, Doc>, &Path),
) -> Result<(), String> {
    let (root, path, server) = target(state, file)?;
    if let Some(server) = server
        && let Some(docs) = state.lang.lock().parked.get_mut(&(root, server.id))
    {
        work(docs, &path);
    }
    Ok(())
}

pub(crate) fn close(state: &Arc<DaemonState>, file: &LangFileParams) -> Result<(), String> {
    on_parked(state, file, |docs, path| {
        if let Some(doc) = docs.get_mut(path) {
            doc.tabs = doc.tabs.saturating_sub(1);
            if doc.tabs == 0 {
                docs.remove(path);
            }
        }
    })?;
    with_running(state, file, |running, path| {
        running.client.close(path);
        if let Some(doc) = running.docs.get_mut(path) {
            doc.tabs = doc.tabs.saturating_sub(1);
            if doc.tabs == 0 {
                running.docs.remove(path);
            }
        }
    })
    .map(|_| ())
}

/// `held` and `edit` as texts to review.
async fn response(
    state: &Arc<DaemonState>,
    file: &LangFileParams,
    result: Value,
    edit: Option<Value>,
    held: Vec<Value>,
) -> Result<LangResponse, String> {
    let (root, ..) = target(state, file)?;
    let buffer = with_running(state, file, |running, path| {
        running
            .docs
            .get(path)
            .map(|doc| (path.to_path_buf(), doc.text.clone()))
    })?
    .flatten();
    let mut waiting = held;
    waiting.extend(edit);
    let mut response = LangResponse {
        result,
        ..LangResponse::default()
    };
    for edit in waiting {
        let (files, refused) = edits::workspace_edit(
            &root,
            &edit,
            buffer
                .as_ref()
                .map(|(path, text)| (path.as_path(), text.as_str())),
        );
        response.held_edits.extend(files);
        response.refused.extend(refused);
    }
    if let Some(session) = &file.session_id {
        classify(state, session, &mut response.held_edits).await;
    }
    Ok(response)
}

/// Gives each edit the hash of the file it was made from, and marks the files `files.write` guards.
/// A file it cannot judge is marked too.
async fn classify(state: &Arc<DaemonState>, session: &str, edits: &mut [LangFileEdit]) {
    let Some(roots) = state.session(session).map(|session| {
        let roots = session.workspace().roots();
        roots
            .iter()
            .map(|root| root.to_path_buf())
            .collect::<Vec<_>>()
    }) else {
        return;
    };
    for edit in edits {
        let path = Path::new(&edit.path);
        let found = roots.iter().enumerate().find_map(|(index, root)| {
            let relative = path.strip_prefix(root).ok()?;
            let index = u32::try_from(index).ok()?;
            Some((index, relative.to_string_lossy().replace('\\', "/")))
        });
        let judged = match found {
            Some((index, relative)) => state.files_needs(session, index, relative).await.ok(),
            None => None,
        };
        match judged {
            Some((guarded, hash)) => {
                edit.harness_or_secret |= guarded;
                edit.base_hash = hash;
            }
            None => edit.harness_or_secret = true,
        }
    }
}

pub(crate) async fn ask(
    state: &Arc<DaemonState>,
    method: &str,
    params: LangPositionParams,
) -> Result<LangResponse, String> {
    let (client, path) = with_running(state, &params.file, |running, path| {
        (running.client.clone(), path.to_path_buf())
    })?
    .ok_or("no language server is running for this file")?;
    let document = json!({"uri": imperium_lsp::to_uri(&path)});
    let at = json!({"line": params.line, "character": params.column});
    let request = match method {
        "textDocument/formatting" => json!({"textDocument": document,
            "options": {"tabSize": 4, "insertSpaces": true}}),
        _ => json!({"textDocument": document, "position": at}),
    };
    let answer = if method == "textDocument/codeAction" {
        let end = (
            params.end_line.unwrap_or(params.line),
            params.end_column.unwrap_or(params.column),
        );
        let start = (params.line, params.column);
        client.code_actions(&path, start, end).await
    } else {
        client.request(method, request).await
    };
    let mut result = answer.map_err(|error| error.to_string())?;
    let mut edit = None;
    if method == "textDocument/formatting" {
        if let Some(edits) = result.as_array().filter(|edits| !edits.is_empty()) {
            edit = Some(json!({"changes": {(imperium_lsp::to_uri(&path)): edits}}));
        }
        result = Value::Null;
    } else if method == "textDocument/codeAction" {
        let actions = result.as_array().cloned().unwrap_or_default();
        let offered: Vec<Value> = actions
            .iter()
            .enumerate()
            .map(|(id, action)| {
                json!({"id": id.to_string(), "title": action["title"],
                    "preferred": action["isPreferred"] == true})
            })
            .collect();
        with_running(state, &params.file, |running, _| running.actions = actions)?;
        result = Value::Array(offered);
    }
    // What a server asked to apply on its own opens nothing.
    with_running(state, &params.file, |running, _| running.held.clear())?;
    response(state, &params.file, result, edit, Vec::new()).await
}

pub(crate) async fn run_action(
    state: &Arc<DaemonState>,
    params: LangRunActionParams,
) -> Result<LangResponse, String> {
    let (client, action) = with_running(state, &params.file, |running, _| {
        running.acted = Some(Instant::now());
        // Only what arrives during this command belongs to it.
        running.held.clear();
        let action = params.action.parse::<usize>().ok();
        let action = action.and_then(|id| running.actions.get(id).cloned());
        (running.client.clone(), action)
    })?
    .ok_or("no language server is running for this file")?;
    let action = action.ok_or("that action is no longer offered")?;
    let action = client
        .resolved(action)
        .await
        .map_err(|error| error.to_string())?;
    // An action is either a command itself or carries one.
    let command = if action["command"].is_string() {
        &action
    } else {
        &action["command"]
    };
    if command["command"].is_string() {
        client
            .request(
                "workspace/executeCommand",
                json!({"command": command["command"], "arguments": command["arguments"]}),
            )
            .await
            .map_err(|error| error.to_string())?;
    }
    // The server's applyEdit reaches the listening task just before the command's answer.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let held = with_running(state, &params.file, |running, _| {
        running.held.drain(..).map(|held| held.edit).collect()
    })?
    .unwrap_or_default();
    let edit = action.get("edit").cloned();
    response(state, &params.file, Value::Null, edit, held).await
}

/// What a server is initialized with. TypeScript's automatic typing acquisition is off: it would run
/// npm and fetch `@types` packages on its own.
fn initialization_options(server: &str, build_code: bool) -> Value {
    match server {
        "rust-analyzer" => json!({
            "cargo": {"buildScripts": {"enable": build_code}},
            "procMacro": {"enable": build_code},
            "checkOnSave": build_code,
        }),
        "typescript" => json!({"disableAutomaticTypingAcquisition": true}),
        _ => Value::Null,
    }
}

/// `lang.check` (66/E10a): the built-in checks of a text. Starts nothing and reads nothing, so it
/// needs no trusted project.
pub(crate) async fn check(
    params: imperium_protocol::methods::LangCheckParams,
) -> Result<imperium_protocol::methods::LangCheckResult, String> {
    use imperium_protocol::methods::{LangCheckResult, LangDiagnostic, LangSeverity};
    let found =
        tokio::task::spawn_blocking(move || imperium_lsp::check::check(&params.path, &params.text))
            .await
            .map_err(|_| "the check did not finish".to_string())?
            .map_err(|_| "the file is larger than 4 MiB, so it is not checked".to_string())?;
    Ok(LangCheckResult {
        diagnostics: found
            .into_iter()
            .map(|f| LangDiagnostic {
                line: f.line,
                column: f.column,
                end_line: f.end_line,
                end_column: f.end_column,
                severity: LangSeverity::Error,
                message: f.message,
                source: Some(f.source.to_string()),
                code: None,
            })
            .collect(),
    })
}

#[cfg(test)]
mod initialization_tests {
    use super::*;

    #[test]
    fn typescript_fetches_no_types_and_rust_runs_no_build_code_by_default() {
        let options = initialization_options("typescript", false);
        assert_eq!(options["disableAutomaticTypingAcquisition"], true);
        let options = initialization_options("rust-analyzer", false);
        assert_eq!(options["cargo"]["buildScripts"]["enable"], false);
        assert_eq!(options["procMacro"]["enable"], false);
        assert!(initialization_options("gopls", false).is_null());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_least_recently_used_server_makes_room_and_the_third_cap_stop_pauses() {
        let now = Instant::now();
        let used: Vec<(Key, Instant)> = (0..4)
            .map(|n| {
                let key = (PathBuf::from("p"), n.to_string());
                (key, now + Duration::from_secs(n))
            })
            .collect();
        let out = over_limit(used.clone(), 4);
        assert_eq!(out, vec![used[0].0.clone()]);
        assert!(over_limit(used, 5).is_empty());
        assert!(backoff(1).is_some() && backoff(2).is_some());
        assert_eq!(backoff(3), None);
    }

    #[test]
    fn a_server_held_for_a_command_is_left_running() {
        let refused = |state| Err((state, String::new()));
        assert!(stays(&refused(LangServerState::Stopped), false, true));
        assert!(!stays(&refused(LangServerState::Paused), false, false));
        assert!(stays(&Ok((0, Sandbox::Policy)), false, false));
        assert!(!stays(&Ok((0, Sandbox::Policy)), false, true));
        assert!(!stays(&Ok((1, Sandbox::Policy)), true, false));
    }
}
