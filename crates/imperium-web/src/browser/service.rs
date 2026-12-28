//! The daemon's browser service: which browser process a session's context goes in, and the
//! bounds on them.
//!
//! One process runs per profile. The `shared` profile is persistent (`<root>/shared`); a
//! `per_session` profile is persistent too, in a folder of its own (`<root>/sessions/<id>`)
//! that ends with the session; the `off` mode keeps nothing, so its sessions get a context in
//! memory that is disposed with the session. Every session has a [`Browser`] of its own in the
//! process: its tabs are its own, and no session sees another's.
//!
//! Waiting for a process to end and removing a folder are blocking work, so they run on the
//! runtime's blocking threads, and always while the service is not placing a session (so a
//! session starting again never meets a folder being removed, or a process still ending).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use super::cleanup::{Lifetime, Retirements, remove_profile_dir};
use super::host::{DirectLauncher, Launcher, ProcessHost};
use super::proxy::{PreviewPorts, ProxyConfig, SessionPorts};
use super::session::Browser;
use super::tools::{BrowserSetup, Takeover};

/// Where a session's cookies and sign-ins live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileMode {
    /// The profile's own default context, shared with the other sessions that use the profile.
    #[default]
    Shared,
    /// A profile of the session's own, kept until the session ends.
    PerSession,
    /// A disposable context in memory: no cookie outlives the session.
    Off,
}

/// How much browser a daemon will run. Only the user raises these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bounds {
    /// Sessions with a live context in one process.
    pub sessions_per_process: usize,
    /// Browser processes at once.
    pub processes: usize,
    /// How long a session's browser may sit unused before its context is closed.
    pub idle_close: Duration,
}

impl Default for Bounds {
    fn default() -> Self {
        Bounds {
            sessions_per_process: 4,
            processes: 2,
            idle_close: Duration::from_secs(600),
        }
    }
}

/// What a [`BrowserService`] runs.
#[derive(Debug, Clone)]
pub struct BrowserConfig {
    pub program: PathBuf,
    /// The folder every profile lives under (`<data>/browser`).
    pub root: PathBuf,
    pub headless: bool,
    pub bounds: Bounds,
    /// How a process is started; the seam where a resource cap unit takes over.
    pub launcher: Arc<dyn Launcher>,
    /// The proxy every browser process's and context's traffic goes through: its bounds and
    /// how it resolves and connects. Its `preview` is set per process and per context from
    /// `preview`.
    pub proxy: ProxyConfig,
    /// Each session's preview ports. A session's browser reaches only its own: an `off`
    /// session's context, and a `per-session` profile's process, get a proxy that admits that
    /// session's ports. The `shared` profile's default context is one for every session that
    /// uses it, so its proxy admits no preview port.
    pub preview: SessionPorts,
    /// Whether an older browser still holds the profile that used to live straight under
    /// `root`. Only tests change it.
    #[doc(hidden)]
    pub legacy_in_use: fn(&Path) -> Option<String>,
}

impl BrowserConfig {
    /// `program` with profiles under `root`, the default bounds and the direct launcher.
    pub fn new(program: PathBuf, root: PathBuf, headless: bool) -> Self {
        BrowserConfig {
            program,
            root,
            headless,
            bounds: Bounds::default(),
            launcher: Arc::new(DirectLauncher),
            proxy: ProxyConfig::default(),
            preview: SessionPorts::default(),
            legacy_in_use,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HostKey {
    Shared,
    Session(String),
    /// A throwaway profile for `off` sessions once the shared process is full.
    Overflow(u32),
}

#[derive(Debug)]
struct Entry {
    key: HostKey,
    host: Arc<ProcessHost>,
    /// The settings generation it was started under.
    generation: u64,
}

/// A session's browser slot, as the service sweeps it for idleness.
struct Slot {
    session: String,
    instance: Weak<tokio::sync::Mutex<Option<Browser>>>,
    /// A browser the user has taken over is in use, whatever its clock says.
    takeover: Weak<Takeover>,
}

/// The program and window mode in force, and how many times they have changed.
#[derive(Clone)]
struct Settings {
    program: PathBuf,
    headless: bool,
    generation: u64,
}

struct Inner {
    config: BrowserConfig,
    settings: Mutex<Settings>,
    hosts: Mutex<Vec<Entry>>,
    /// Starting a process or choosing one happens one session at a time, so two sessions never
    /// both start the process one of them could use, and the bounds hold. Ending processes and
    /// removing profile folders happens under it too.
    launching: tokio::sync::Mutex<()>,
    slots: Mutex<Vec<Slot>>,
    overflow: AtomicU32,
    /// The removal of the folders left behind at start, which placing waits for.
    cleanup: Mutex<Option<tokio::task::JoinHandle<()>>>,
    retirements: Retirements,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Inner {
    fn drop(&mut self) {
        // No browser outlives the service, whoever still holds a handle to its process.
        for entry in locked(&self.hosts).drain(..) {
            entry.host.retire();
        }
    }
}

/// Retires the debugger and stops every process before waiting for the worker results.
async fn end_entries(entries: Vec<Entry>) -> bool {
    let tickets: Vec<_> = entries.iter().map(|entry| entry.host.retire()).collect();
    futures_util::future::join_all(tickets.into_iter().map(|ticket| ticket.wait()))
        .await
        .into_iter()
        .all(|gone| gone)
}

/// The browser service: owned by the daemon, shared by every session.
pub struct BrowserService {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for BrowserService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserService")
            .field("program", &self.program())
            .finish_non_exhaustive()
    }
}

impl BrowserService {
    /// A service with nothing running yet. Inside a Tokio runtime it also closes the contexts
    /// of sessions idle for [`Bounds::idle_close`].
    pub fn new(config: BrowserConfig) -> Arc<Self> {
        migrate_legacy_profile(&config.root, config.legacy_in_use);
        let inner = Arc::new(Inner {
            settings: Mutex::new(Settings {
                program: config.program.clone(),
                headless: config.headless,
                generation: 0,
            }),
            config,
            hosts: Mutex::new(Vec::new()),
            launching: tokio::sync::Mutex::new(()),
            slots: Mutex::new(Vec::new()),
            overflow: AtomicU32::new(1),
            cleanup: Mutex::new(None),
            retirements: Retirements::default(),
        });
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let every = (inner.config.bounds.idle_close / 4)
                .clamp(Duration::from_millis(50), Duration::from_secs(60));
            let weak = Arc::downgrade(&inner);
            runtime.spawn(async move {
                loop {
                    tokio::time::sleep(every).await;
                    let Some(inner) = weak.upgrade() else { break };
                    inner.sweep();
                }
            });
        }
        Arc::new(BrowserService { inner })
    }

    /// The loopback ports `session_id`'s browser may reach: its own running preview. Grant
    /// the port when the preview starts serving and drop the grant when it stops.
    pub fn preview_ports(&self, session_id: &str) -> PreviewPorts {
        self.inner.config.preview.for_session(session_id)
    }

    /// The browser program this service starts.
    pub fn program(&self) -> PathBuf {
        locked(&self.inner.settings).program.clone()
    }

    pub fn headless(&self) -> bool {
        locked(&self.inner.settings).headless
    }

    /// The settings now name this program and window mode. When they differ from the ones in
    /// force, every browser is closed and its process ended, and each session's browser starts
    /// again, under the new settings, on its next use. Returns at once: the processes are ended
    /// in the background, and placing a session waits for that, so none starts on a profile a
    /// process still holds. True when anything changed.
    pub fn reconfigure(&self, program: PathBuf, headless: bool) -> bool {
        {
            let mut settings = locked(&self.inner.settings);
            if settings.program == program && settings.headless == headless {
                return false;
            }
            settings.program = program;
            settings.headless = headless;
            settings.generation += 1;
        }
        self.inner.close_browsers();
        let inner = Arc::clone(&self.inner);
        let retire = async move {
            let _placing = inner.launching.lock().await;
            end_entries(inner.take_stale()).await;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(retire);
            }
            Err(_) => block_on(retire),
        }
        true
    }

    /// Closes every session's browser and ends every browser process, waiting for each to be
    /// gone. The service starts browsers again on the next `open`.
    pub async fn shutdown(&self) {
        let _placing = self.inner.launching.lock().await;
        self.inner.close_browsers();
        let all = std::mem::take(&mut *locked(&self.inner.hosts));
        end_entries(all).await;
        self.inner.retirements.settle().await;
    }

    /// Removes the profile folders nobody can be using: a throwaway one left by a daemon that
    /// stopped, and a per-session one of a session `exists` says is gone (neither live nor
    /// resumable). Placing a session waits for the removal.
    pub fn remove_orphans(&self, exists: &dyn Fn(&str) -> bool) {
        let root = &self.inner.config.root;
        let running: Vec<PathBuf> = locked(&self.inner.hosts)
            .iter()
            .map(|entry| entry.host.profile_dir().to_path_buf())
            .collect();
        let mut stale: Vec<PathBuf> = Vec::new();
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("off-") && entry.path().is_dir() {
                stale.push(entry.path());
            }
        }
        let sessions = root.join("sessions");
        for entry in std::fs::read_dir(&sessions).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.path().is_dir() && !exists(&name) {
                stale.push(entry.path());
            }
        }
        stale.retain(|folder| !running.contains(folder) && !self.inner.retirements.pending(folder));
        if stale.is_empty() {
            return;
        }
        let remove = move || {
            for folder in stale {
                remove_profile_dir(&folder);
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                *locked(&self.inner.cleanup) = Some(runtime.spawn_blocking(remove));
            }
            Err(_) => remove(),
        }
    }

    /// A session's handle to the service; its browser starts on first use.
    pub fn session(self: &Arc<Self>, session_id: &str, mode: ProfileMode) -> BrowserSetup {
        let setup = BrowserSetup::new(Arc::clone(self), session_id, mode);
        let mut slots = locked(&self.inner.slots);
        slots.retain(|slot| slot.instance.strong_count() > 0);
        slots.push(Slot {
            session: session_id.to_string(),
            instance: Arc::downgrade(&setup.instance),
            takeover: Arc::downgrade(&setup.takeover),
        });
        setup
    }

    /// Starts a session's browser: a context of its own in a process that has room (the process
    /// is started first if need be), with one blank tab.
    pub async fn open(&self, mode: ProfileMode, session_id: &str) -> Result<Browser, String> {
        let (host, live) = {
            let _one_at_a_time = self.inner.launching.lock().await;
            let host = self.inner.host_for(mode, session_id).await?;
            let live = host.conn.enter();
            (host, live)
        };
        // An `off` session's context gets a proxy of its own, which admits its preview ports.
        let context_proxy = (mode == ProfileMode::Off).then(|| ProxyConfig {
            preview: self.inner.config.preview.for_session(session_id),
            ..self.inner.config.proxy.clone()
        });
        Browser::start(host, context_proxy, live).await
    }

    /// A session ended: its browser closes, and so does the process of its own profile. With
    /// `delete_profile`, the profile's folder is removed too (the session is gone for good).
    /// Waits for a session being placed, then for the process to be gone, before the folder is
    /// touched; a session that starts again afterwards waits for this.
    pub async fn end_session(&self, session_id: &str, delete_profile: bool) {
        let instances: Vec<_> = locked(&self.inner.slots)
            .iter()
            .filter(|slot| slot.session == session_id)
            .filter_map(|slot| slot.instance.upgrade())
            .collect();
        for instance in instances {
            // A call in flight holds the browser; it closes when the session's tools are dropped.
            if let Ok(mut guard) = instance.try_lock()
                && let Some(mut browser) = guard.take()
            {
                browser.close_now();
            }
        }
        let own = HostKey::Session(session_id.to_string());
        // The processes that serve this session now: only those end, however long the wait
        // for the placing lock takes. A process started for the session after this call (it
        // was resumed or unarchived) is not this call's to end.
        let mine: Vec<Arc<ProcessHost>> = locked(&self.inner.hosts)
            .iter()
            .filter(|entry| entry.key == own)
            .map(|entry| Arc::clone(&entry.host))
            .collect();
        let _placing = self.inner.launching.lock().await;
        let removed: Vec<Entry> = {
            let mut hosts = locked(&self.inner.hosts);
            let (gone, kept) = std::mem::take(&mut *hosts)
                .into_iter()
                .partition(|entry| mine.iter().any(|host| Arc::ptr_eq(host, &entry.host)));
            *hosts = kept;
            gone
        };
        let ended = end_entries(removed).await;
        // The folder also needs clearance from any earlier cancelled retirement.
        let in_use = locked(&self.inner.hosts)
            .iter()
            .any(|entry| entry.key == own);
        if delete_profile && ended && !in_use && valid_session_id(session_id) {
            let folder = self.inner.profile_dir(&own);
            if self.inner.retirements.ready(&folder).await {
                self.inner.retirements.remove(folder).await;
            }
        }
    }

    /// The user clears the shared profile: every open browser closes, the shared process ends
    /// and its folder is deleted.
    pub async fn clear_shared(&self) -> Result<(), String> {
        let instances: Vec<_> = locked(&self.inner.slots)
            .iter()
            .filter_map(|slot| slot.instance.upgrade())
            .collect();
        for instance in instances {
            if let Some(mut browser) = instance.lock().await.take() {
                browser.close_now();
            }
        }
        let _placing = self.inner.launching.lock().await;
        let removed: Vec<Entry> = {
            let mut hosts = locked(&self.inner.hosts);
            let (gone, kept) = std::mem::take(&mut *hosts)
                .into_iter()
                .partition(|entry| entry.key == HostKey::Shared);
            *hosts = kept;
            gone
        };
        let folder = self.inner.profile_dir(&HostKey::Shared);
        if !end_entries(removed).await || !self.inner.retirements.ready(&folder).await {
            return Err("the browser is still running; try again".into());
        }
        self.inner.retirements.remove(folder).await;
        Ok(())
    }

    /// `end_session` for a caller that is not async: on the runtime if there is one, else
    /// finished before this returns.
    pub fn end_session_detached(self: &Arc<Self>, session_id: &str, delete_profile: bool) {
        let service = Arc::clone(self);
        let id = session_id.to_string();
        let work = async move { service.end_session(&id, delete_profile).await };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(work);
            }
            Err(_) => block_on(work),
        }
    }

    /// Closes the contexts that have been idle for the bound's time, now.
    pub fn close_idle(&self) {
        self.inner.sweep();
    }

    /// The ids of the browser processes running, for the tests that look at what the operating
    /// system sees.
    #[doc(hidden)]
    pub fn process_ids(&self) -> Vec<u32> {
        locked(&self.inner.hosts)
            .iter()
            .filter_map(|entry| entry.host.process_id())
            .collect()
    }
}

/// Runs `work` to its end on a runtime of its own, for a caller outside any.
fn block_on(work: impl std::future::Future<Output = ()>) {
    match tokio::runtime::Builder::new_current_thread().build() {
        Ok(runtime) => runtime.block_on(work),
        Err(error) => tracing::warn!(%error, "could not run the browser's cleanup"),
    }
}

/// Whether `id` can be a folder's name under the profiles folder: letters, digits, `-` and `_`.
fn valid_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Before the service, the one profile lived straight under `root`. If it is there and the
/// shared profile is not, everything in `root` that is not another profile moves into
/// `root/shared`, so the sign-ins it holds are kept.
fn migrate_legacy_profile(root: &Path, in_use: fn(&Path) -> Option<String>) -> Migration {
    migrate_with(root, &|from, to| std::fs::rename(from, to), &in_use)
}

/// How a try at the move went.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Migration {
    /// No profile straight under the folder, or the shared one is already there.
    NotNeeded,
    /// The profile moved into `shared`.
    Done,
    /// An older browser (what holds it is named) still holds the profile; it moves on a later
    /// start.
    InUse(String),
    /// It stopped half way; the next try carries on.
    Failed,
}

/// The move, with how an entry is moved and whether the legacy browser is running chosen by the
/// caller. The entries move into `shared.migrating`, and that is renamed to `shared` only once
/// every one has moved, so a crash leaves either no shared profile or a whole one, and the next
/// start finishes what was begun. Nothing moves while the old browser holds its profile.
fn migrate_with(
    root: &Path,
    mover: &dyn Fn(&Path, &Path) -> std::io::Result<()>,
    in_use: &dyn Fn(&Path) -> Option<String>,
) -> Migration {
    let shared = root.join("shared");
    let staging = root.join("shared.migrating");
    let resuming = staging.exists();
    let legacy = root.join("Local State").exists() || root.join("Default").exists();
    if shared.exists() || !(resuming || legacy) {
        return Migration::NotNeeded;
    }
    if let Some(holder) = in_use(root) {
        tracing::warn!(%holder, "an older browser still holds the saved browser profile");
        return Migration::InUse(holder);
    }
    if let Err(error) = std::fs::create_dir_all(&staging) {
        tracing::warn!(%error, "could not make the folder the shared browser profile moves into");
        return Migration::Failed;
    }
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        if text == "shared.migrating" || text == "sessions" || text.starts_with("off-") {
            continue;
        }
        if let Err(error) = mover(&entry.path(), &staging.join(&name)) {
            tracing::warn!(%error, file = %text, "could not move a file into the shared browser profile");
            return Migration::Failed;
        }
    }
    if let Err(error) = std::fs::rename(&staging, &shared) {
        tracing::warn!(%error, "could not finish moving the shared browser profile");
        return Migration::Failed;
    }
    Migration::Done
}

/// What holds the profile straight under `root`, if a browser does (for the message and the
/// log): on Windows its `lockfile` cannot be opened for writing, and elsewhere its
/// `SingletonLock` names a host and a process. A lock made on another host, or naming a process
/// that is gone or is not a browser (its id was reused), is a stale one and holds nothing.
fn legacy_in_use(root: &Path) -> Option<String> {
    if root.join("lockfile").exists()
        && std::fs::OpenOptions::new()
            .write(true)
            .open(root.join("lockfile"))
            .is_err()
    {
        return Some("its lock file".to_string());
    }
    let target = std::fs::read_link(root.join("SingletonLock")).ok()?;
    // "<host>-<pid>"
    let target = target.to_string_lossy().into_owned();
    let Some((host, pid)) = target.rsplit_once('-') else {
        return Some("a lock of an unknown kind".to_string());
    };
    let Ok(pid) = pid.parse::<u32>() else {
        return Some("a lock of an unknown kind".to_string());
    };
    if crate::launch::host_name().is_some_and(|here| here != host) {
        return None;
    }
    if !crate::launch::process_alive(pid) {
        return None;
    }
    // A process with that id runs. Where it can be told, one that is not a browser means the
    // lock is a stale one whose id was reused; otherwise the lock stands.
    if let Some(name) = crate::launch::process_name(pid) {
        let name = name.to_ascii_lowercase();
        let browser = ["chrome", "chromium", "msedge", "edge", "google chrome"]
            .iter()
            .any(|known| name.contains(known));
        return browser.then(|| format!("process {pid}"));
    }
    Some(format!("process {pid}"))
}

impl Inner {
    /// Where the profile of `key` lives.
    fn profile_dir(&self, key: &HostKey) -> PathBuf {
        let root = &self.config.root;
        match key {
            HostKey::Shared => root.join("shared"),
            HostKey::Session(id) => root.join("sessions").join(id),
            HostKey::Overflow(n) => root.join(format!("off-{n}")),
        }
    }

    /// Closes every session's browser (a call in flight finds its process gone on its next
    /// call and starts a new one).
    fn close_browsers(&self) {
        let instances: Vec<_> = locked(&self.slots)
            .iter()
            .filter_map(|slot| slot.instance.upgrade())
            .collect();
        for instance in instances {
            if let Ok(mut guard) = instance.try_lock()
                && let Some(mut browser) = guard.take()
            {
                browser.close_now();
            }
        }
    }

    /// The processes started under settings that are no longer in force, out of the list.
    fn take_stale(&self) -> Vec<Entry> {
        let generation = locked(&self.settings).generation;
        let mut hosts = locked(&self.hosts);
        let (stale, kept) = std::mem::take(&mut *hosts)
            .into_iter()
            .partition(|entry| entry.generation != generation);
        *hosts = kept;
        stale
    }

    /// The process for a session's context: one that has room, started if there is none and
    /// the bounds allow another. Called with `launching` held.
    async fn host_for(
        &self,
        mode: ProfileMode,
        session_id: &str,
    ) -> Result<Arc<ProcessHost>, String> {
        // Folders left behind at start are gone before anything is placed in the profiles.
        let cleanup = locked(&self.cleanup).take();
        if let Some(cleanup) = cleanup {
            let _ = cleanup.await;
        }
        // A process started under older settings is ended and waited for first.
        end_entries(self.take_stale()).await;
        let bounds = self.config.bounds;
        let full = |what: &str| {
            format!(
                "the browser is at its limit ({what}); a session's browser closes after {} \
                 minutes unused, or end a session that uses it",
                (bounds.idle_close.as_secs() / 60).max(1)
            )
        };
        let (existing, count) = {
            let mut hosts = locked(&self.hosts);
            // A browser that died is replaced, not reused.
            hosts.retain(|entry| {
                if entry.host.is_dead() {
                    entry.host.retire();
                    false
                } else {
                    true
                }
            });
            let has_room = |entry: &Entry| entry.host.conn.live() < bounds.sessions_per_process;
            let wanted = |key: &HostKey| match mode {
                ProfileMode::Shared | ProfileMode::Off => *key == HostKey::Shared,
                ProfileMode::PerSession => *key == HostKey::Session(session_id.to_string()),
            };
            let primary = hosts.iter().find(|entry| wanted(&entry.key));
            let pick = match primary {
                Some(entry) if has_room(entry) => Some(entry),
                Some(_) if mode != ProfileMode::Off => {
                    return Err(full(&format!(
                        "{} sessions are using it",
                        bounds.sessions_per_process
                    )));
                }
                // An `off` session keeps nothing, so any process with room will do; if none
                // has, a throwaway one is started below when the bounds allow.
                _ if mode == ProfileMode::Off => hosts
                    .iter()
                    .find(|entry| matches!(entry.key, HostKey::Overflow(_)) && has_room(entry)),
                _ => None,
            };
            (pick.map(|entry| Arc::clone(&entry.host)), hosts.len())
        };
        if let Some(host) = existing {
            return Ok(host);
        }
        if count >= bounds.processes {
            return Err(full(&format!("{} browsers are running", bounds.processes)));
        }
        let key = match mode {
            ProfileMode::PerSession => {
                if !valid_session_id(session_id) {
                    return Err("this session's id cannot name a browser profile".into());
                }
                HostKey::Session(session_id.to_string())
            }
            _ if locked(&self.hosts)
                .iter()
                .any(|entry| entry.key == HostKey::Shared) =>
            {
                HostKey::Overflow(self.overflow.fetch_add(1, Ordering::SeqCst))
            }
            _ => HostKey::Shared,
        };
        self.start_host(key).await
    }

    async fn start_host(&self, key: HostKey) -> Result<Arc<ProcessHost>, String> {
        // The profile that older versions kept straight under the folder is moved before a
        // shared one starts, and never replaced by a fresh one: sign-ins would be lost.
        if key == HostKey::Shared {
            match migrate_legacy_profile(&self.config.root, self.config.legacy_in_use) {
                Migration::InUse(holder) => {
                    return Err(format!(
                        "an older browser ({holder}) still holds the saved browser profile; \
                         close it and try again"
                    ));
                }
                Migration::Failed => {
                    return Err(
                        "the saved browser profile could not be moved into place; see \
                                the daemon's log, and try again"
                            .into(),
                    );
                }
                Migration::Done | Migration::NotNeeded => {}
            }
        }
        let dir = self.profile_dir(&key);
        if !self.retirements.ready(&dir).await {
            return Err(
                "the previous browser has not confirmed it stopped; its profile is retained".into(),
            );
        }
        let lifetime = Lifetime::new(dir, matches!(key, HostKey::Overflow(_)));
        self.retirements.record(lifetime.path(), lifetime.ticket());
        let settings = locked(&self.settings).clone();
        // The process's own proxy admits the preview ports of the one session whose profile it
        // is; a process shared by sessions admits none (an `off` session's context has a proxy
        // of its own).
        let proxy = ProxyConfig {
            preview: match &key {
                HostKey::Session(id) => self.config.preview.for_session(id),
                HostKey::Shared | HostKey::Overflow(_) => PreviewPorts::default(),
            },
            ..self.config.proxy.clone()
        };
        let host = ProcessHost::start(
            self.config.launcher.as_ref(),
            &settings.program,
            lifetime,
            settings.headless,
            &proxy,
        )
        .await?;
        let host = Arc::new(host);
        let entry = Entry {
            key,
            host: Arc::clone(&host),
            generation: settings.generation,
        };
        // The settings changed while it started: it is not the browser they ask for.
        if locked(&self.settings).generation != settings.generation {
            end_entries(vec![entry]).await;
            return Err("the browser's settings changed while it started; try again".into());
        }
        locked(&self.hosts).push(entry);
        Ok(host)
    }

    /// Closes the browsers idle for too long, and the processes of throwaway or per-session
    /// profiles nobody uses.
    fn sweep(&self) {
        let idle = self.config.bounds.idle_close;
        let instances: Vec<_> = {
            let mut slots = locked(&self.slots);
            slots.retain(|slot| slot.instance.strong_count() > 0);
            slots
                .iter()
                // A browser the user has taken over is in use, whatever its clock says.
                .filter(|slot| {
                    !slot
                        .takeover
                        .upgrade()
                        .is_some_and(|takeover| takeover.user_driving())
                })
                .filter_map(|slot| slot.instance.upgrade())
                .collect()
        };
        for instance in instances {
            // A browser a call holds is in use, whatever its clock says.
            let Ok(mut guard) = instance.try_lock() else {
                continue;
            };
            if guard
                .as_ref()
                .is_some_and(|browser| browser.last_used().elapsed() >= idle)
                && let Some(mut browser) = guard.take()
            {
                browser.close_now();
            }
        }
        // Not while a session is being placed. The processes end on a blocking thread.
        if let Ok(_launching) = self.launching.try_lock() {
            let idle_hosts: Vec<Entry> = {
                let mut hosts = locked(&self.hosts);
                let (idle, kept) = std::mem::take(&mut *hosts)
                    .into_iter()
                    .partition(|entry| entry.key != HostKey::Shared && entry.host.conn.live() == 0);
                *hosts = kept;
                idle
            };
            for entry in idle_hosts {
                entry.host.retire();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::browser_for_tests;
    use crate::browser::testing::process_exists;
    use axum::Router;
    use axum::response::Html;
    use axum::routing::get;

    /// A site with a few pages: `/a`, `/b`, `/c` have titles, `/a` links to `/c` in a new
    /// window, `/set` sets a cookie, and `/show` writes the cookies the page can see.
    async fn site() -> String {
        let page = |title: &'static str, body: &'static str| {
            get(move || async move {
                Html(format!(
                    "<html><head><title>{title}</title></head><body>{body}</body></html>"
                ))
            })
        };
        let app = Router::new()
            .route(
                "/a",
                page("Page A", r#"<a id="pop" target="_blank" href="/c">pop</a>"#),
            )
            .route("/b", page("Page B", "second"))
            .route("/c", page("Page C", "popup"))
            .route(
                "/frame",
                page("Frame", r#"<iframe src="/file.bin"></iframe>"#),
            )
            .route(
                "/cross",
                get(
                    |axum::extract::Query(query): axum::extract::Query<
                        std::collections::HashMap<String, String>,
                    >| async move {
                        let to = query.get("to").cloned().unwrap_or_default();
                        Html(format!(
                            "<html><head><title>Cross</title></head><body>\
                             <iframe src=\"{to}/file.bin\"></iframe></body></html>"
                        ))
                    },
                ),
            )
            .route(
                "/link",
                page(
                    "Link",
                    r#"<a id="dl" href="/file.bin" download="report.bin">get</a>"#,
                ),
            )
            .route(
                "/file.bin",
                get(|| async {
                    (
                        [
                            ("content-type", "application/octet-stream"),
                            ("content-disposition", "attachment; filename=\"report.bin\""),
                        ],
                        vec![1u8; 64],
                    )
                }),
            )
            .route(
                "/set",
                get(|| async {
                    (
                        [("set-cookie", "sentinel=1; Path=/")],
                        Html("<html><head><title>Set</title></head><body>set</body></html>"),
                    )
                }),
            )
            .route(
                "/show",
                page(
                    "Show",
                    "<script>document.write('cookies=[' + document.cookie + ']')</script>",
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        base
    }

    fn service(program: PathBuf, root: &std::path::Path, bounds: Bounds) -> Arc<BrowserService> {
        let mut config = BrowserConfig::new(program, root.to_path_buf(), true);
        config.bounds = bounds;
        // The fixtures are served from loopback.
        config.proxy.loopback_for_tests = true;
        BrowserService::new(config)
    }

    #[tokio::test]
    async fn shutdown_waits_for_retirement_that_a_cancelled_shutdown_already_detached() {
        let root = tempfile::tempdir().unwrap();
        let service = service("unused-browser".into(), root.path(), Bounds::default());
        let (done, ticket) = super::super::cleanup::Ticket::pending();
        service.inner.retirements.record(root.path(), ticket);
        let first = tokio::spawn({
            let service = Arc::clone(&service);
            async move { service.shutdown().await }
        });
        tokio::task::yield_now().await;
        assert!(
            !first.is_finished(),
            "the host list is empty but retirement is outstanding"
        );
        first.abort();
        assert!(first.await.unwrap_err().is_cancelled());
        let second = tokio::spawn({
            let service = Arc::clone(&service);
            async move { service.shutdown().await }
        });
        tokio::task::yield_now().await;
        assert!(!second.is_finished());
        done.send(Some(true)).unwrap();
        tokio::time::timeout(Duration::from_secs(2), second)
            .await
            .unwrap()
            .unwrap();
    }

    /// Prints what the browsers of a test wrote under `root` when the test fails, so that a race
    /// can be told from a loaded machine.
    struct PrintOnFailure(std::path::PathBuf);

    impl Drop for PrintOnFailure {
        fn drop(&mut self) {
            if !std::thread::panicking() {
                return;
            }
            let mut folders = vec![self.0.clone()];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        folders.push(path);
                    } else if entry.file_name() == "imperium-browser.log" {
                        let log = std::fs::read(&path).unwrap_or_default();
                        eprintln!("--- {}\n{}", path.display(), String::from_utf8_lossy(&log));
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn a_browser_that_cannot_start_says_so_and_a_bad_session_id_names_no_profile() {
        let root = tempfile::tempdir().unwrap();
        let service = service(
            PathBuf::from("imperium-no-such-browser"),
            root.path(),
            Bounds::default(),
        );
        let error = service.open(ProfileMode::Shared, "s").await.unwrap_err();
        assert!(error.contains("could not start"), "{error}");
        for id in ["", "..", "a/b", "a\\b", "x y"] {
            let error = service.open(ProfileMode::PerSession, id).await.unwrap_err();
            assert!(
                error.contains("cannot name a browser profile"),
                "{id}: {error}"
            );
        }
        assert!(
            !root.path().join("sessions").exists(),
            "no profile folder was made for a bad id"
        );
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn two_sessions_use_the_browser_at_once_and_each_sees_only_its_own_tabs() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let base = site().await;
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program, root.path(), Bounds::default());
        let (first, second) = tokio::join!(
            service.open(ProfileMode::Shared, "first"),
            service.open(ProfileMode::Shared, "second"),
        );
        let (mut first, mut second) = (first.unwrap(), second.unwrap());
        // One process holds both.
        assert_eq!(service.process_ids().len(), 1);
        // They work at the same time: each opens pages while the other does.
        let url = |path: &str| format!("{base}/{path}");
        let (url_a, url_c) = (url("a"), url("c"));
        let (a, c) = tokio::join!(first.open(&url_a, false), second.open(&url_c, false));
        assert!(a.unwrap().starts_with("Page A"));
        assert!(c.unwrap().starts_with("Page C"));
        first.open(&url("b"), true).await.unwrap();
        let tabs = first.tabs().await.unwrap();
        assert_eq!(
            tabs.iter()
                .map(|tab| tab.title.as_str())
                .collect::<Vec<_>>(),
            ["Page A", "Page B"]
        );
        let tabs = second.tabs().await.unwrap();
        assert_eq!(
            tabs.iter()
                .map(|tab| (tab.id.as_str(), tab.title.as_str()))
                .collect::<Vec<_>>(),
            [("1", "Page C")],
            "the second session sees none of the first's tabs"
        );
        // A page of the first that opens a window gives the first a tab, and the second nothing.
        first.switch_tab("1").await.unwrap();
        first.click("#pop").await.unwrap();
        let notices = first.notices().await;
        assert!(
            notices.iter().any(|line| line.contains("opened tab 3")),
            "{notices:?}"
        );
        assert_eq!(first.tabs().await.unwrap().len(), 3);
        assert!(second.notices().await.is_empty());
        assert_eq!(second.tabs().await.unwrap().len(), 1);
        // Tab ids are per session: the second cannot name the first's tab 2, and closing its
        // own last tab is refused whatever the first has.
        assert!(
            second
                .switch_tab("2")
                .await
                .unwrap_err()
                .contains("there is no tab")
        );
        assert!(
            second
                .close_tab("1")
                .await
                .unwrap_err()
                .contains("last tab")
        );
        // Ending the first leaves the second's page where it was.
        drop(first);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(second.read().await.unwrap().contains("Page C"));
        assert_eq!(second.tabs().await.unwrap().len(), 1);
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn off_mode_leaves_no_cookie_behind_after_the_context_closes() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let base = site().await;
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program, root.path(), Bounds::default());
        let cookies = |text: String| text.contains("cookies=[sentinel=1]");

        let mut one = service.open(ProfileMode::Off, "one").await.unwrap();
        assert!(one.isolated());
        one.open(&format!("{base}/set"), false).await.unwrap();
        // Positive control: the page that set it sees it, in the same context.
        assert!(cookies(
            one.open(&format!("{base}/show"), false).await.unwrap()
        ));
        // Another context open at the same time does not.
        let mut other = service.open(ProfileMode::Off, "other").await.unwrap();
        assert!(!cookies(
            other.open(&format!("{base}/show"), false).await.unwrap()
        ));
        // The profile's own context does not either.
        let mut shared = service.open(ProfileMode::Shared, "shared").await.unwrap();
        assert!(!shared.isolated());
        assert!(!cookies(
            shared.open(&format!("{base}/show"), false).await.unwrap()
        ));

        // The context closes, and a new one finds no cookie.
        drop(one);
        let mut again = service.open(ProfileMode::Off, "again").await.unwrap();
        let text = again.open(&format!("{base}/show"), false).await.unwrap();
        assert!(text.contains("cookies=[]"), "{text}");
        // Nothing of it was written into the profile either.
        let on_disk = std::fs::read_dir(root.path().join("shared").join("Default"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .any(|entry| entry.file_name() == "Cookies")
            })
            .unwrap_or(false);
        if on_disk {
            let bytes = std::fs::read(root.path().join("shared").join("Default").join("Cookies"))
                .unwrap_or_default();
            assert!(
                !bytes.windows(8).any(|window| window == b"sentinel"),
                "the cookie reached the profile"
            );
        }
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_second_process_on_one_profile_cannot_start() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        // This is why one process serves a profile and sessions get contexts in it: before the
        // service, every session started a process of its own on the same folder.
        let profile = tempfile::tempdir().unwrap();
        let first = ProcessHost::start(
            &DirectLauncher,
            &program,
            Lifetime::new(profile.path().to_path_buf(), false),
            true,
            &ProxyConfig::default(),
        )
        .await
        .expect("the first process starts");
        assert!(!first.is_dead());
        let second = ProcessHost::start(
            &DirectLauncher,
            &program,
            Lifetime::new(profile.path().to_path_buf(), false),
            true,
            &ProxyConfig::default(),
        )
        .await;
        let error = second.expect_err("the second process on the same profile must not start");
        eprintln!("second process on one profile: {error}");
        assert!(!first.is_dead(), "the first one was not disturbed");
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn the_bounds_hold_and_an_off_session_goes_to_a_throwaway_process_when_the_shared_one_is_full()
     {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(
            program,
            root.path(),
            Bounds {
                sessions_per_process: 1,
                processes: 2,
                idle_close: Duration::from_secs(600),
            },
        );
        let one = service.open(ProfileMode::Shared, "one").await.unwrap();
        // The shared process is full: another shared session is refused, not squeezed in.
        let error = service.open(ProfileMode::Shared, "two").await.unwrap_err();
        assert!(error.contains("at its limit"), "{error}");
        // An off session keeps nothing, so it gets a throwaway process of its own.
        let off = service.open(ProfileMode::Off, "off").await.unwrap();
        assert_eq!(service.process_ids().len(), 2);
        // Both processes are at their limit and so are the processes: refused.
        let error = service.open(ProfileMode::Off, "more").await.unwrap_err();
        assert!(error.contains("at its limit"), "{error}");
        // Room made by ending a session is used again.
        drop(off);
        service.close_idle();
        let again = service.open(ProfileMode::Off, "again").await.unwrap();
        drop((one, again));
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_browser_idle_for_too_long_is_closed_and_one_in_use_is_not() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(
            program,
            root.path(),
            Bounds {
                idle_close: Duration::from_millis(1500),
                ..Bounds::default()
            },
        );
        let setup = service.session("idle", ProfileMode::Off);
        {
            let mut guard = setup.instance.lock().await;
            let mut browser = service.open(ProfileMode::Off, "idle").await.unwrap();
            // Idle counts from the last use, not from when starting it began.
            browser.touch();
            *guard = Some(browser);
        }
        // Not yet idle.
        service.close_idle();
        assert!(setup.instance.lock().await.is_some());
        // Idle for longer than the bound, but a call holds it: left alone.
        let held = setup.instance.lock().await;
        tokio::time::sleep(Duration::from_millis(1800)).await;
        service.close_idle();
        assert!(held.is_some());
        // A user driving it keeps it open however long it has been idle.
        setup.takeover.set_user(true);
        drop(held);
        service.close_idle();
        assert!(setup.instance.lock().await.is_some());
        setup.takeover.set_user(false);
        // The service's own sweep closes it; the next tool call would start a new one.
        for _ in 0..50 {
            if setup.instance.lock().await.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(setup.instance.lock().await.is_none());
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_per_session_profile_has_a_process_and_a_folder_of_its_own_that_end_with_the_session()
    {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program, root.path(), Bounds::default());
        let mine = service.open(ProfileMode::PerSession, "mine").await.unwrap();
        let theirs = service
            .open(ProfileMode::PerSession, "theirs")
            .await
            .unwrap();
        assert_eq!(service.process_ids().len(), 2);
        let folder = root.path().join("sessions").join("mine");
        assert!(folder.is_dir());
        drop((mine, theirs));
        // Ending the session ends its browser and waits for it, so the folder is gone when the
        // call returns: nothing is left to refill it.
        service.end_session("mine", true).await;
        assert_eq!(service.process_ids().len(), 1);
        assert!(!folder.exists(), "the folder ends with the session");
        // The folder goes whether or not a process of it was running.
        std::fs::create_dir_all(root.path().join("sessions").join("gone")).unwrap();
        service.end_session("gone", true).await;
        assert!(!root.path().join("sessions").join("gone").exists());
        // Ending without deleting keeps it, for the session's resume.
        service.end_session("theirs", false).await;
        assert!(root.path().join("sessions").join("theirs").is_dir());
        assert!(root.path().join("sessions").join("theirs").is_dir());
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn dropping_the_service_leaves_no_browser_process_behind() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program, root.path(), Bounds::default());
        let browser = service.open(ProfileMode::Off, "s").await.unwrap();
        let pids = service.process_ids();
        assert_eq!(pids.len(), 1);
        assert!(process_exists(pids[0]));
        // Even a session's browser that outlives the service does not keep the process.
        drop(service);
        let mut gone = false;
        for _ in 0..100 {
            if !process_exists(pids[0]) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(gone, "the browser process {} is still running", pids[0]);
        drop(browser);
    }

    #[test]
    fn a_profile_straight_under_the_folder_moves_into_the_shared_one() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        std::fs::create_dir_all(path.join("Default")).unwrap();
        std::fs::write(path.join("Default").join("Cookies"), "c").unwrap();
        std::fs::write(path.join("Local State"), "s").unwrap();
        std::fs::create_dir_all(path.join("sessions").join("one")).unwrap();
        std::fs::create_dir_all(path.join("off-1")).unwrap();
        migrate_legacy_profile(path, |_| None);
        assert_eq!(
            std::fs::read_to_string(path.join("shared").join("Default").join("Cookies")).unwrap(),
            "c"
        );
        assert!(path.join("shared").join("Local State").is_file());
        assert!(!path.join("Default").exists() && !path.join("Local State").exists());
        assert!(!path.join("shared.migrating").exists());
        // The other profiles stay where they are.
        assert!(path.join("sessions").join("one").is_dir() && path.join("off-1").is_dir());
        // Once the shared profile exists nothing moves again.
        std::fs::write(path.join("Local State"), "new").unwrap();
        migrate_legacy_profile(path, |_| None);
        assert!(path.join("Local State").is_file());
        // A folder that never held a profile gets none made.
        let empty = tempfile::tempdir().unwrap();
        migrate_legacy_profile(empty.path(), |_| None);
        assert!(!empty.path().join("shared").exists());
    }

    #[test]
    fn a_move_that_stops_half_way_leaves_no_shared_profile_and_the_next_start_finishes_it() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        std::fs::create_dir_all(path.join("Default")).unwrap();
        std::fs::write(path.join("Default").join("Cookies"), "c").unwrap();
        for name in ["Local State", "Variations", "a-file", "z-file"] {
            std::fs::write(path.join(name), name).unwrap();
        }
        // The third entry cannot be moved, as when the daemon stops there.
        let moved = std::cell::Cell::new(0);
        let failing = |from: &Path, to: &Path| {
            moved.set(moved.get() + 1);
            if moved.get() == 3 {
                return Err(std::io::Error::other("stopped"));
            }
            std::fs::rename(from, to)
        };
        migrate_with(path, &failing, &|_| None);
        assert!(
            !path.join("shared").exists(),
            "a half-made profile is not the profile"
        );
        assert!(path.join("shared.migrating").is_dir());
        // The next start picks up where it was, and only then is the profile named.
        migrate_with(path, &|from, to| std::fs::rename(from, to), &|_| None);
        assert!(!path.join("shared.migrating").exists());
        assert_eq!(
            std::fs::read_to_string(path.join("shared").join("Default").join("Cookies")).unwrap(),
            "c"
        );
        for name in ["Local State", "Variations", "a-file", "z-file"] {
            assert!(path.join("shared").join(name).is_file(), "{name}");
            assert!(!path.join(name).exists(), "{name}");
        }
    }

    #[test]
    fn nothing_moves_while_the_old_browser_holds_its_profile_and_it_moves_when_it_does_not() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        std::fs::write(path.join("Local State"), "s").unwrap();
        migrate_with(path, &|from, to| std::fs::rename(from, to), &|_| {
            Some("process 7".to_string())
        });
        assert!(path.join("Local State").is_file());
        assert!(!path.join("shared").exists() && !path.join("shared.migrating").exists());
        migrate_with(path, &|from, to| std::fs::rename(from, to), &|_| None);
        assert!(path.join("shared").join("Local State").is_file());
    }

    #[test]
    fn profiles_nobody_can_be_using_are_removed_at_start() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        for folder in ["sessions/alive", "sessions/ended", "off-3", "shared"] {
            std::fs::create_dir_all(path.join(folder)).unwrap();
        }
        let service = service(PathBuf::from("chrome"), path, Bounds::default());
        service.remove_orphans(&|id| id == "alive");
        assert!(path.join("sessions").join("alive").is_dir());
        assert!(!path.join("sessions").join("ended").exists());
        assert!(!path.join("off-3").exists());
        assert!(path.join("shared").is_dir());
    }

    #[tokio::test]
    async fn new_settings_replace_the_programs_in_force_and_a_bogus_one_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let service = service(PathBuf::from("a-browser"), root.path(), Bounds::default());
        assert!(!service.reconfigure(PathBuf::from("a-browser"), true));
        assert!(service.reconfigure(PathBuf::from("another"), true));
        assert_eq!(service.program(), PathBuf::from("another"));
        assert!(service.reconfigure(PathBuf::from("another"), false));
        assert!(!service.headless());
        let error = service.open(ProfileMode::Shared, "s").await.unwrap_err();
        assert!(error.contains("another"), "{error}");
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn shutting_the_service_down_ends_its_browsers_so_the_profile_can_be_used_again() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program, root.path(), Bounds::default());
        let setup = service.session("s", ProfileMode::Shared);
        let browser = service.open(ProfileMode::Shared, "s").await.unwrap();
        let first = service.process_ids();
        assert_eq!(first.len(), 1);
        *setup.instance.lock().await = Some(browser);
        service.shutdown().await;
        // Gone when `shutdown` returns, not some time after.
        assert!(
            !process_exists(first[0]),
            "the browser outlived the shutdown"
        );
        assert!(service.process_ids().is_empty());
        assert!(setup.instance.lock().await.is_none());
        // The same profile starts again: a process still holding it would have blocked this.
        let mut again = service.open(ProfileMode::Shared, "s").await.unwrap();
        let base = site().await;
        assert!(
            again
                .open(&format!("{base}/a"), false)
                .await
                .unwrap()
                .starts_with("Page A")
        );
        assert_ne!(service.process_ids(), first);
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_reconfigure_ends_the_old_browsers_and_the_next_one_starts_under_the_new_settings() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program.clone(), root.path(), Bounds::default());
        let setup = service.session("s", ProfileMode::Shared);
        *setup.instance.lock().await = Some(service.open(ProfileMode::Shared, "s").await.unwrap());
        let old = service.process_ids();
        assert_eq!(old.len(), 1);
        // The settings now spell the program another way, which counts as a change. (A `.`
        // segment would not: paths compare by component, and that one is dropped.)
        let dir = program.parent().unwrap();
        let respelled = dir
            .join("..")
            .join(dir.file_name().unwrap())
            .join(program.file_name().unwrap());
        assert_ne!(respelled, program);
        let changed = service.reconfigure(respelled, true);
        assert!(changed);
        // The old browser was closed at once; the next call starts a new one, and placing it
        // waits until the old process is gone, so the profile is free.
        assert!(setup.instance.lock().await.is_none());
        let mut again = service.open(ProfileMode::Shared, "s").await.unwrap();
        assert!(!process_exists(old[0]), "the old browser is still running");
        assert_ne!(service.process_ids(), old);
        let base = site().await;
        assert!(
            again
                .open(&format!("{base}/a"), false)
                .await
                .unwrap()
                .starts_with("Page A")
        );
    }

    /// The session's notices, read again until one names the refused file or 15 s pass: the
    /// browser reports a frame's download when it gets to it, which on a loaded machine is late.
    async fn notices_until_file(browser: &mut Browser) -> Vec<String> {
        let mut told = Vec::new();
        for _ in 0..100 {
            told.extend(browser.notices().await);
            if told.iter().any(|line| line.contains("file.bin")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        told
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_download_of_a_cross_site_frame_or_of_a_tab_in_the_background_is_the_sessions_own() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let base = site().await;
        // A second site: another port, and another name for the same machine.
        let other = site().await.replace("127.0.0.1", "localhost");
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program, root.path(), Bounds::default());
        let mut a = service.open(ProfileMode::Shared, "a").await.unwrap();
        let mut b = service.open(ProfileMode::Shared, "b").await.unwrap();
        a.open(&format!("{base}/a"), false).await.unwrap();
        // B's page holds a frame of the other site, which downloads a file.
        let framed = format!("{base}/cross?to={other}");
        b.open(&framed, false).await.unwrap();
        let told = notices_until_file(&mut b).await;
        assert!(
            a.notices().await.is_empty(),
            "A was told of B's frame's download"
        );
        assert!(
            told.iter()
                .any(|line| line.contains("refused it") && line.contains("file.bin")),
            "B was not told of its own frame's download: {told:?}"
        );
        // A same-site frame of a tab that is not the active one is B's as well.
        b.open(&format!("{base}/frame"), false).await.unwrap();
        b.open(&format!("{base}/b"), true).await.unwrap();
        // The frame's tab is in the background now, however late the browser reports its download.
        let told = notices_until_file(&mut b).await;
        assert!(
            told.iter()
                .any(|line| line.contains("refused it") && line.contains("file.bin")),
            "a background tab's frame download was lost: {told:?}"
        );
        assert!(a.notices().await.is_empty());
    }

    /// Runs where Chrome, Chromium, or Edge is installed; skipped elsewhere.
    #[tokio::test]
    async fn a_download_is_told_to_the_session_it_belongs_to_and_to_no_other() {
        let Some(program) = browser_for_tests() else {
            return;
        };
        let base = site().await;
        let root = tempfile::tempdir().unwrap();
        let _output = PrintOnFailure(root.path().to_path_buf());
        let service = service(program, root.path(), Bounds::default());
        let mut a = service.open(ProfileMode::Shared, "a").await.unwrap();
        let mut b = service.open(ProfileMode::Shared, "b").await.unwrap();
        a.open(&format!("{base}/a"), false).await.unwrap();
        // A frame inside B's page downloads a file, and then B ends.
        b.open(&format!("{base}/frame"), false).await.unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(a.notices().await.is_empty(), "A was told of B's download");
        drop(b);
        assert!(
            a.notices().await.is_empty(),
            "A was told of an ended session's"
        );
        // Positive control: a download A's own page starts is A's.
        a.open(&format!("{base}/link"), false).await.unwrap();
        a.click("#dl").await.unwrap();
        // The browser reports it a moment after the click, later on a busy machine.
        let notices = notices_until_file(&mut a).await;
        assert!(
            notices
                .iter()
                .any(|line| line.contains("refused it") && line.contains("/file.bin")),
            "{notices:?}"
        );
    }

    /// A config whose program is no browser and whose legacy profile check answers `in_use`.
    fn legacy_service(root: &Path, in_use: fn(&Path) -> Option<String>) -> Arc<BrowserService> {
        let mut config = BrowserConfig::new(
            PathBuf::from("imperium-no-such-browser"),
            root.to_path_buf(),
            true,
        );
        config.legacy_in_use = in_use;
        BrowserService::new(config)
    }

    #[tokio::test]
    async fn a_shared_browser_is_never_started_over_a_profile_that_has_not_moved() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("Default")).unwrap();
        std::fs::write(root.path().join("Local State"), "s").unwrap();
        let held = legacy_service(root.path(), |_| Some("process 7".to_string()));
        for mode in [ProfileMode::Shared, ProfileMode::Off] {
            let error = held.open(mode, "s").await.unwrap_err();
            assert!(
                error.contains("older browser (process 7) still holds"),
                "{error}"
            );
        }
        assert!(
            !root.path().join("shared").exists(),
            "a fresh profile was made over the old one"
        );
        assert!(root.path().join("Local State").is_file());
        // Once the old browser is gone the profile moves, and the start goes on (to fail here
        // only because the program is no browser).
        let free = legacy_service(root.path(), |_| None);
        let error = free.open(ProfileMode::Shared, "s").await.unwrap_err();
        assert!(error.contains("could not start"), "{error}");
        assert!(root.path().join("shared").join("Local State").is_file());
    }

    #[tokio::test]
    async fn ending_a_session_ends_only_the_process_it_had_and_never_one_started_after() {
        use crate::browser::host::FirstPage;
        use crate::browser::testing::{Reply, answering, mock_pipe};
        use serde_json::json;
        let mock = |dir: &Path| {
            let (pipe, _) = mock_pipe(false, |command| match command["method"].as_str() {
                Some("Target.getTargets") => Reply::Answer(json!({"targetInfos": []})),
                _ => answering(command),
            });
            let conn = crate::browser::conn::Conn::new(pipe, dir.join("log"));
            let first = FirstPage {
                id: "T0".into(),
                context: "C".into(),
            };
            Arc::new(ProcessHost::assemble(conn, None, first, dir))
        };
        let root = tempfile::tempdir().unwrap();
        let service = service(PathBuf::from("chrome"), root.path(), Bounds::default());
        let folder = root.path().join("sessions").join("x");
        std::fs::create_dir_all(&folder).unwrap();
        let old = mock(&folder);
        locked(&service.inner.hosts).push(Entry {
            key: HostKey::Session("x".into()),
            host: Arc::clone(&old),
            generation: 0,
        });
        // The placing lock is held, so the session's end waits; meanwhile the session is
        // resumed and a process of its own is started for it.
        let placing = service.inner.launching.lock().await;
        let ending = {
            let service = Arc::clone(&service);
            tokio::spawn(async move { service.end_session("x", true).await })
        };
        tokio::time::sleep(Duration::from_millis(200)).await;
        let new = mock(&folder);
        locked(&service.inner.hosts).push(Entry {
            key: HostKey::Session("x".into()),
            host: Arc::clone(&new),
            generation: 0,
        });
        drop(placing);
        ending.await.unwrap();
        let hosts = locked(&service.inner.hosts);
        assert_eq!(hosts.len(), 1);
        assert!(
            Arc::ptr_eq(&hosts[0].host, &new),
            "the new process was ended"
        );
        assert!(old.conn.retired(), "the old process was not ended");
        assert!(!new.conn.retired());
        assert!(
            folder.is_dir(),
            "the folder of a running process was removed"
        );
    }

    #[tokio::test]
    async fn ending_a_session_for_good_removes_its_folder_when_no_new_process_started() {
        use crate::browser::host::FirstPage;
        use crate::browser::testing::{answering, mock_pipe};
        let root = tempfile::tempdir().unwrap();
        let service = service(PathBuf::from("chrome"), root.path(), Bounds::default());
        let folder = root.path().join("sessions").join("y");
        std::fs::create_dir_all(&folder).unwrap();
        let (pipe, _) = mock_pipe(false, answering);
        let conn = crate::browser::conn::Conn::new(pipe, folder.join("log"));
        let first = FirstPage {
            id: "T0".into(),
            context: "C".into(),
        };
        let host = Arc::new(ProcessHost::assemble(conn, None, first, &folder));
        locked(&service.inner.hosts).push(Entry {
            key: HostKey::Session("y".into()),
            host: Arc::clone(&host),
            generation: 0,
        });
        service.end_session("y", true).await;
        assert!(host.conn.retired(), "its process was not ended");
        assert!(locked(&service.inner.hosts).is_empty());
        assert!(!folder.exists(), "the folder stayed");
    }
}
