//! Pull requests bound to sessions. The monitor keeps one cached [`PrStatus`] per distinct pull
//! request (sessions on the same pull request share one poll), refreshes it from GitHub, and
//! tells every client when it changes (`pull_requests.changed`). The card, the CLI and the
//! phone read only this cache; no client polls GitHub.
//!
//! A session shows `watching` while its pull request is open and `merged` once it merges, and
//! is archived when the pull request closes (`sessions.auto_archive_on_pr_close`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use imperium_api::time::unix_ms as now_ms;
use imperium_github::{GitHub, MergeSettings};
use imperium_protocol::methods::{
    PULL_REQUESTS_CHANGED, PrState, PrStatus, PullRequestsChangedParams,
};
use tokio::sync::Notify;

use crate::DaemonState;

mod auto_merge;
mod binding;
mod checkouts;
mod orphans;
mod poll;
mod status;
mod switches;
#[cfg(test)]
mod tests;
mod url;

use status::pr_url;

#[cfg(test)]
use imperium_api::secrets::authority_end;
pub use orphans::disable_before_push;
pub(crate) use url::{
    check_repo, check_repo_blocking, github_repo, origin_repo, parse_pr_url, work_folder,
};

/// How long a repository's allowed merge methods are kept before they are read again.
const SETTINGS_TTL: Duration = Duration::from_secs(300);
/// The longest wait between two polls of a pull request that keeps failing.
const MAX_BACKOFF: Duration = Duration::from_secs(900);
/// The longest poll interval while a client shows the card.
const SUBSCRIBED_INTERVAL: Duration = Duration::from_secs(60);
const TITLE_CHARS: usize = 200;
const NAME_CHARS: usize = 100;
const NAMES_SHOWN: usize = 20;
/// How many reads in a row that say `UNKNOWN` keep the mergeability last known for the same
/// head commit and base branch. GitHub works it out lazily and answers `UNKNOWN` for a while
/// after a change; the card stays on what it knew instead of flapping, and says unknown once a
/// third read in a row still does.
const UNKNOWN_HELD: u32 = 2;
const ERROR_CHARS: usize = 200;
/// The file in the data folder that lists pull requests whose auto-merge still has to be turned
/// off (see [`Orphan`]).
const ORPHANS_FILE: &str = "auto-merge-to-turn-off.json";
/// The most entries the turn-off list keeps; past it the oldest are dropped.
const MAX_ORPHANS: usize = 100;
/// The first wait before a turn-off that failed is tried again; it doubles up to [`MAX_BACKOFF`].
const ORPHAN_RETRY: Duration = Duration::from_secs(30);
const MOVED_NOTICE: &str =
    "auto-merge was turned off because new commits were pushed after you enabled it";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    /// Lower case: GitHub names are case-insensitive.
    repo: String,
    number: u64,
}

#[derive(Debug)]
struct Tracked {
    /// The repository as it was bound (`owner/name`).
    repo: String,
    number: u64,
    /// The last good status, with `error` set while the latest poll fails.
    status: Option<PrStatus>,
    /// The latest poll's error, also when there is no good status yet.
    last_error: Option<String>,
    failures: u32,
    next_due: Instant,
    /// When the status was last read successfully.
    read_at: Option<Instant>,
    /// The head commit the user confirmed when the desktop app turned auto-merge on through
    /// Imperium. Kept with the binding across restarts. While auto-merge is on and the head
    /// differs, the poll turns auto-merge off. `None` when Imperium did not enable it (it was
    /// enabled elsewhere, or before this was recorded): then the poll leaves it alone.
    confirmed_head: Option<String>,
    /// How many reads in a row had their `UNKNOWN` mergeability replaced by the last known one.
    unknown_held: u32,
}

/// A pull request that nothing follows any more (its session was deleted, archived or moved to
/// another pull request) while Imperium's auto-merge request is still on at GitHub. Kept in the
/// data folder until the turn-off works or GitHub says auto-merge is already off, so a failure
/// does not leave an unwatched pull request set to merge unseen.
#[derive(Debug, Clone)]
struct Orphan {
    repo: String,
    number: u64,
    /// The head commit the user confirmed.
    head: String,
}

impl Orphan {
    fn matches(&self, repo: &str, number: u64) -> bool {
        self.number == number && self.repo.eq_ignore_ascii_case(repo)
    }
}

/// An [`Orphan`] with where its retries stand (only the orphan itself is persisted).
#[derive(Debug)]
struct Retry {
    orphan: Orphan,
    attempts: u32,
    next_at: Instant,
    /// Whether the user was told about the failure in this daemon run.
    told: bool,
}

#[derive(Debug, Default)]
struct Orphans {
    loaded: bool,
    list: Vec<Retry>,
}

/// A session's binding: its pull request and its own switches.
#[derive(Debug, Clone)]
struct Binding {
    key: Key,
    auto_fix: bool,
    auto_archive_on_close: bool,
}

#[derive(Debug, Default)]
struct Inner {
    sessions: HashMap<String, Binding>,
    tracked: HashMap<Key, Tracked>,
    settings: HashMap<String, (Instant, Result<MergeSettings, String>)>,
}

/// The daemon's pull-request cache and poller.
#[derive(Debug)]
pub struct PrMonitor {
    inner: Mutex<Inner>,
    github: OnceLock<Arc<dyn GitHub>>,
    base: Mutex<Duration>,
    started: AtomicBool,
    subscribers: AtomicUsize,
    kick: Notify,
    orphans: Mutex<Orphans>,
    /// Review wakes: comment cursors, attempts and the card's untrusted-text notice.
    review: crate::autofix::review::Ledger,
}

/// Held by a connection that shows pull requests; the poller runs faster meanwhile.
#[derive(Debug)]
pub(crate) struct Watch(Arc<PrMonitor>);

impl Drop for Watch {
    fn drop(&mut self) {
        self.0.subscribers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Default for PrMonitor {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            github: OnceLock::new(),
            base: Mutex::new(Duration::from_secs(120)),
            started: AtomicBool::new(false),
            subscribers: AtomicUsize::new(0),
            kick: Notify::new(),
            orphans: Mutex::default(),
            review: crate::autofix::review::Ledger::default(),
        }
    }
}

impl PrMonitor {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the poller with `base` as the idle interval. A second call changes only the
    /// interval (the first call's source stays).
    pub fn start(
        self: &Arc<Self>,
        daemon: &Arc<DaemonState>,
        github: Arc<dyn GitHub>,
        base: Duration,
    ) {
        let _ = self.github.set(github);
        *self.base.lock().unwrap_or_else(PoisonError::into_inner) = base;
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let monitor = Arc::clone(self);
        let daemon = Arc::downgrade(daemon);
        tokio::spawn(async move {
            loop {
                let Some(state) = daemon.upgrade() else {
                    return;
                };
                let wait = monitor.poll(&state, false).await;
                drop(state);
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = monitor.kick.notified() => {}
                }
            }
        });
    }

    /// Sets the GitHub source without starting the poller, so a test drives [`Self::poll`]
    /// itself.
    #[cfg(feature = "testing")]
    pub fn attach(&self, github: Arc<dyn GitHub>) {
        let _ = self.github.set(github);
    }

    /// The review-wake state.
    pub(crate) fn ledger(&self) -> &crate::autofix::review::Ledger {
        &self.review
    }

    /// Tells the clients of every session bound to `repo#number` that the card's review-wake
    /// notice or its count of ignored comments changed.
    pub(crate) fn announce_flags(&self, state: &DaemonState, repo: &str, number: u64) {
        let key = key_of(repo, number);
        let ids: Vec<String> = self
            .lock()
            .sessions
            .iter()
            .filter(|(_, binding)| binding.key == key)
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            if let Ok(status) = self.status(&id) {
                state.announce(
                    PULL_REQUESTS_CHANGED,
                    PullRequestsChangedParams {
                        session_id: id,
                        status: Some(status),
                    },
                );
            }
        }
    }

    /// A connection that shows pull requests holds this while it does.
    pub(crate) fn watch(self: &Arc<Self>) -> Watch {
        self.subscribers.fetch_add(1, Ordering::SeqCst);
        Watch(Arc::clone(self))
    }

    fn interval(&self) -> Duration {
        let base = *self.base.lock().unwrap_or_else(PoisonError::into_inner);
        if self.subscribers.load(Ordering::SeqCst) > 0 {
            base.min(SUBSCRIBED_INTERVAL)
        } else {
            base
        }
    }

    /// The pull requests still worth watching, as `(session id, repo, number)`: bound and not
    /// yet seen merged or closed. They keep a daemon that nobody else uses from exiting.
    pub(crate) fn watched(&self) -> Vec<(String, String, u64)> {
        let inner = self.lock();
        inner
            .sessions
            .iter()
            .filter_map(|(id, binding)| {
                let tracked = inner.tracked.get(&binding.key)?;
                let over = tracked
                    .status
                    .as_ref()
                    .is_some_and(|s| matches!(s.state, PrState::Merged | PrState::Closed));
                (!over).then(|| (id.clone(), tracked.repo.clone(), tracked.number))
            })
            .collect()
    }

    /// The link of the pull request a session is bound to.
    pub(crate) fn url_of(&self, session_id: &str) -> Option<String> {
        let inner = self.lock();
        let tracked = inner.tracked.get(&inner.sessions.get(session_id)?.key)?;
        Some(pr_url(&tracked.repo, tracked.number))
    }

    /// The repository and number of the pull request a session is bound to.
    pub(crate) fn target_of(&self, session_id: &str) -> Option<(String, u64)> {
        let inner = self.lock();
        let tracked = inner.tracked.get(&inner.sessions.get(session_id)?.key)?;
        Some((tracked.repo.clone(), tracked.number))
    }

    /// The cached status of a session's pull request.
    pub(crate) fn status(&self, session_id: &str) -> Result<PrStatus, String> {
        const UNBOUND: &str = "no pull request is bound to this session";
        let status = {
            let inner = self.lock();
            let key = &inner.sessions.get(session_id).ok_or(UNBOUND)?.key;
            let tracked = inner.tracked.get(key).ok_or(UNBOUND)?;
            tracked.status.clone().ok_or_else(|| {
                tracked.last_error.as_ref().map_or_else(
                    || "the pull request has not been read yet".to_string(),
                    |error| format!("the pull request could not be read: {error}"),
                )
            })?
        };
        Ok(self.personal(session_id, status))
    }

    /// The session's cached status when it was read without error less than one poll interval
    /// ago, so a bind does not spend GitHub quota on a pull request the poller just read.
    pub(crate) fn fresh_status(&self, session_id: &str) -> Option<PrStatus> {
        let interval = self.interval();
        let status = {
            let inner = self.lock();
            let tracked = inner.tracked.get(&inner.sessions.get(session_id)?.key)?;
            let fresh = tracked.read_at.is_some_and(|at| at.elapsed() < interval);
            tracked
                .status
                .clone()
                .filter(|s| fresh && s.error.is_none())?
        };
        Some(self.personal(session_id, status))
    }
}

fn key_of(repo: &str, number: u64) -> Key {
    Key {
        repo: repo.to_ascii_lowercase(),
        number,
    }
}
