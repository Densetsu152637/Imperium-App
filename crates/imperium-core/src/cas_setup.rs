//! The user's consent to the maths tool's environment, and the daemon's part in setting it up.
//!
//! The first attended local session on the user's own connection raises one `builtin.setup`
//! approval; nothing is downloaded before a yes. The environment itself, the approval record and
//! the lock that keeps two setups apart are `imperium_local::cas_env`'s.

use crate::DaemonState;
use imperium_local::cas_env::{self, Pins, Status};
use imperium_local::searxng_env::{HttpFetch, SystemRunner};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The kind of the approval that asks for the setup.
pub(crate) const APPROVAL_KIND: &str = "builtin.setup";

const OFF: &str = "turned off (tools.cas.enabled)";
const INTERRUPTED: &str = "the setup was interrupted before it finished";

/// What `cas.state` answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CasView {
    /// `not_set_up`, `setting_up`, `ready`, `failed` or `unavailable`.
    pub state: String,
    pub reason: Option<String>,
    /// Whether there is anything on disk or on record that Remove would clear.
    pub removable: bool,
    pub size: String,
    pub source: String,
    pub folder: String,
}

/// What this run of the daemon knows about one data folder.
#[derive(Default)]
struct Run {
    running: bool,
    asked: bool,
    /// The approval card that is waiting.
    card: Option<u64>,
    /// Sessions that may raise the question, once their creator is known to be the user.
    candidates: HashSet<String>,
}

static RUNS: LazyLock<Mutex<HashMap<PathBuf, Run>>> = LazyLock::new(Mutex::default);

fn runs() -> MutexGuard<'static, HashMap<PathBuf, Run>> {
    RUNS.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Why the last setup did not finish; there while one runs.
fn marker(data_dir: &Path) -> PathBuf {
    cas_env::root(data_dir).join("daemon-setup.error")
}

fn available(pins: Option<&Pins>) -> Result<&Pins, &'static str> {
    match pins {
        Some(pins) if !pins.uv_sha256.is_empty() => Ok(pins),
        _ => Err("there is no verified download for this machine"),
    }
}

fn view(data_dir: &Path, enabled: bool, pins: Option<&Pins>) -> CasView {
    let running = runs().get(data_dir).is_some_and(|run| run.running);
    let failure = std::fs::read_to_string(marker(data_dir)).ok();
    let status = pins.map(|pins| cas_env::status(data_dir, pins));
    let (state, reason) = match status {
        _ if !enabled => ("unavailable", Some(OFF.to_owned())),
        _ if running => ("setting_up", None),
        Some(Status::Ready(_)) => ("ready", None),
        _ if failure.is_some() => ("failed", failure.clone()),
        Some(Status::Declined) => ("not_set_up", Some("the setup was declined".to_owned())),
        Some(Status::Outdated) => ("not_set_up", Some("out of date".to_owned())),
        Some(Status::NotSetUp) => match available(pins) {
            Ok(_) => ("not_set_up", None),
            Err(why) => ("unavailable", Some(why.to_owned())),
        },
        None => (
            "unavailable",
            Some("uv publishes no build for this machine".to_owned()),
        ),
    };
    CasView {
        state: state.to_owned(),
        reason,
        removable: failure.is_some() || status.is_some_and(|status| status != Status::NotSetUp),
        size: cas_env::SIZE.to_owned(),
        source: cas_env::SOURCE.to_owned(),
        folder: cas_env::root(data_dir).display().to_string(),
    }
}

/// Runs `install` on its own thread. Its failure is kept until a later setup or a removal.
fn start(
    data_dir: &Path,
    install: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    {
        let mut runs = runs();
        let run = runs.entry(data_dir.to_path_buf()).or_default();
        if run.running {
            return Ok(());
        }
        run.running = true;
    }
    let (data_dir, path) = (data_dir.to_path_buf(), marker(data_dir));
    let _ = std::fs::create_dir_all(cas_env::root(&data_dir));
    let _ = std::fs::write(&path, INTERRUPTED);
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(install))
            .unwrap_or_else(|_| Err("the setup stopped unexpectedly".into()));
        match outcome {
            Ok(()) => {
                let _ = std::fs::remove_file(&path);
            }
            Err(why) => {
                tracing::warn!("the maths tool's setup failed: {why}");
                let _ = std::fs::write(&path, why);
            }
        }
        if let Some(run) = runs().get_mut(&data_dir) {
            run.running = false;
        }
    });
    Ok(())
}

/// `cas_env::setup`, waiting while another process holds the setup lock.
fn install(data_dir: &Path, pins: &Pins, handle: tokio::runtime::Handle) -> Result<(), String> {
    let fetch = HttpFetch::new(handle)?;
    let runner = SystemRunner {
        timeout: cas_env::TIMEOUT,
    };
    let tools = cas_env::Tools {
        fetch: &fetch,
        runner: &runner,
        vars: std::env::vars().collect(),
        grant: &cas_env::grant,
    };
    let since = Instant::now();
    loop {
        match cas_env::setup(data_dir, pins, &tools, &mut |_| {}) {
            Ok(_) => return Ok(()),
            Err(why) if busy(&why) && since.elapsed() < 2 * cas_env::TIMEOUT => {
                std::thread::sleep(Duration::from_secs(2));
            }
            Err(why) => return Err(why),
        }
    }
}

fn busy(why: &str) -> bool {
    why.starts_with("already running")
}

fn summary(data_dir: &Path, pins: &Pins) -> String {
    format!(
        "Set up the exact calculator for agents? It needs its own Python: {}, from {} (uv {}), \
         into {}. Declining is remembered.",
        cas_env::SIZE,
        cas_env::SOURCE,
        pins.uv_version,
        cas_env::root(data_dir).display()
    )
}

impl DaemonState {
    fn cas_enabled(&self) -> bool {
        self.settings().tools.cas.enabled
    }

    pub(crate) fn cas_view(&self) -> CasView {
        view(
            self.data_dir(),
            self.cas_enabled(),
            Pins::current().as_ref(),
        )
    }

    /// Starts the setup. The caller has the user's yes.
    pub(crate) fn start_cas_setup(&self) -> Result<(), String> {
        if !self.cas_enabled() {
            return Err(OFF.into());
        }
        let pins = Pins::current();
        let pins = available(pins.as_ref())?.clone();
        let handle = tokio::runtime::Handle::try_current().map_err(|error| error.to_string())?;
        let data_dir = self.data_dir().to_path_buf();
        let card = runs().get_mut(&data_dir).and_then(|run| run.card.take());
        if let Some(card) = card {
            self.approvals()
                .withdraw(self, card, "the setup was started another way");
        }
        start(&data_dir.clone(), move || install(&data_dir, &pins, handle))
    }

    /// Removes the environment, the recorded answer and the last failure.
    pub(crate) fn remove_cas(&self) -> Result<(), String> {
        let data_dir = self.data_dir();
        if runs().get(data_dir).is_some_and(|run| run.running) {
            return Err("it is being set up; remove it when that has finished".into());
        }
        cas_env::remove(data_dir)?;
        match std::fs::remove_file(marker(data_dir)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error.to_string());
            }
            _ => {}
        }
        if let Some(run) = runs().get_mut(data_dir) {
            run.asked = false;
        }
        Ok(())
    }

    /// Notes an attended local session that would have the tool. It asks nothing yet: only
    /// [`Self::offer_cas_setup`] does, for a session the user's own connection created. An
    /// environment the user approved earlier that is now out of date is rebuilt here; the
    /// returned notice says so.
    pub(crate) fn note_cas_session(&self, id: &str) -> Option<String> {
        let data_dir = self.data_dir();
        runs()
            .entry(data_dir.to_path_buf())
            .or_default()
            .candidates
            .insert(id.to_owned());
        let outdated = Pins::current()
            .is_some_and(|pins| cas_env::status(data_dir, &pins) == Status::Outdated);
        if !outdated || marker(data_dir).exists() {
            return None;
        }
        self.start_cas_setup().ok()?;
        Some(
            "The maths tool is being rebuilt in the background; new sessions have it when \
             that is done."
                .into(),
        )
    }

    /// Raises the one setup question for session `id`, if [`Self::note_cas_session`] noted it
    /// and nothing was answered, tried or asked before.
    pub(crate) fn offer_cas_setup(self: &Arc<Self>, id: &str) {
        self.offer_with(id, Pins::current().as_ref());
    }

    fn offer_with(self: &Arc<Self>, id: &str, pins: Option<&Pins>) {
        let data_dir = self.data_dir().to_path_buf();
        let noted = runs()
            .get_mut(&data_dir)
            .is_some_and(|run| run.candidates.remove(id));
        let Ok(pins) = available(pins) else {
            return;
        };
        if !noted
            || !self.cas_enabled()
            || cas_env::status(&data_dir, pins) != Status::NotSetUp
            || marker(&data_dir).exists()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        {
            let mut runs = runs();
            let run = runs.entry(data_dir.clone()).or_default();
            if run.asked || run.running {
                return;
            }
            run.asked = true;
        }
        let (card, answer) =
            self.approvals()
                .request_with_id(self, APPROVAL_KIND, summary(&data_dir, pins));
        if let Some(run) = runs().get_mut(&data_dir) {
            run.card = Some(card);
        }
        // Weak: a question nobody answers must not keep the daemon, and with it every session and
        // the lock on its journal, for as long as it waits.
        let daemon = Arc::downgrade(self);
        handle.spawn(async move {
            // A dropped or withdrawn request is no answer: nothing is recorded.
            let Ok(yes) = answer.await else { return };
            if let Some(run) = runs().get_mut(&data_dir) {
                run.card = None;
            }
            let outcome = if yes {
                let Some(daemon) = daemon.upgrade() else {
                    return;
                };
                daemon.start_cas_setup()
            } else {
                cas_env::decline(&data_dir)
            };
            if let Err(why) = outcome {
                tracing::warn!("the answer about the maths tool was not applied: {why}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_config::{Config, Layer, Paths};

    fn daemon(home: &tempfile::TempDir) -> Arc<DaemonState> {
        let settings = Config::from_layers([Layer::defaults()]).settings().unwrap();
        DaemonState::new(Paths::under(home.path()), settings, None)
    }

    fn pins() -> Pins {
        Pins {
            uv_version: "0.14.0".into(),
            target: "t".into(),
            uv_sha256: "00".into(),
        }
    }

    fn finished(data_dir: &Path) {
        while runs().get(data_dir).is_some_and(|run| run.running) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_state_says_why_the_tool_is_missing() {
        let data = tempfile::tempdir().unwrap();
        let fresh = view(data.path(), true, Some(&pins()));
        assert_eq!(
            (fresh.state.as_str(), fresh.removable),
            ("not_set_up", false)
        );
        assert_eq!(
            view(data.path(), false, Some(&pins())).reason.as_deref(),
            Some(OFF)
        );
        assert_eq!(view(data.path(), true, None).state, "unavailable");
        cas_env::decline(data.path()).unwrap();
        let declined = view(data.path(), true, Some(&pins()));
        assert_eq!(
            (declined.state.as_str(), declined.removable),
            ("not_set_up", true)
        );
        assert!(declined.reason.unwrap().contains("declined"));
    }

    #[test]
    fn a_failed_setup_shows_why_and_can_be_retried() {
        let data = tempfile::tempdir().unwrap();
        start(data.path(), || Err("no network".into())).unwrap();
        finished(data.path());
        let failed = view(data.path(), true, Some(&pins()));
        assert_eq!(failed.state, "failed");
        assert_eq!(failed.reason.as_deref(), Some("no network"));
        start(data.path(), || Ok(())).unwrap();
        finished(data.path());
        assert_eq!(view(data.path(), true, Some(&pins())).state, "not_set_up");
    }

    #[test]
    fn an_interrupted_setup_is_shown_as_failed() {
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(cas_env::root(data.path())).unwrap();
        std::fs::write(marker(data.path()), INTERRUPTED).unwrap();
        let view = view(data.path(), true, Some(&pins()));
        assert_eq!(view.reason.as_deref(), Some(INTERRUPTED));
    }

    #[tokio::test]
    async fn a_waiting_question_does_not_keep_the_daemon() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(&home);
        state.note_cas_session("a");
        state.offer_with("a", Some(&pins()));
        assert_eq!(state.approvals().list().len(), 1);
        // The question's task waits for its answer.
        tokio::task::yield_now().await;
        let ended = Arc::downgrade(&state);
        drop(state);
        assert!(ended.upgrade().is_none());
    }

    #[tokio::test]
    async fn one_question_downloads_nothing_and_a_no_is_remembered() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(&home);
        let data = state.data_dir().to_path_buf();
        let pins = pins();
        // A session nothing noted (headless, scheduled, remote) asks nothing.
        state.offer_with("other", Some(&pins));
        assert!(state.approvals().list().is_empty());
        assert_eq!(state.note_cas_session("a"), None);
        state.note_cas_session("b");
        state.offer_with("a", Some(&pins));
        state.offer_with("b", Some(&pins));
        let cards = state.approvals().list();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].kind, APPROVAL_KIND);
        let text = &cards[0].summary;
        assert!(text.contains(cas_env::SIZE) && text.contains("pypi.org"));
        assert!(text.contains(&cas_env::root(&data).display().to_string()));
        assert!(!cas_env::root(&data).exists());
        state.approvals().respond(cards[0].id, false);
        while cas_env::status(&data, &pins) != Status::Declined {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        state.note_cas_session("c");
        state.offer_with("c", Some(&pins));
        assert!(state.approvals().list().is_empty());
        // Remove clears the answer, so the question comes again.
        state.remove_cas().unwrap();
        state.note_cas_session("d");
        state.offer_with("d", Some(&pins));
        assert_eq!(state.approvals().list().len(), 1);
    }
}
