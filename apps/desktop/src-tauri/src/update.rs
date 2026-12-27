//! Self-update. The app checks its release channel on a schedule the user picks (every 1, 7, or
//! 28 days, measured from the last successful check, which is saved so it holds across
//! restarts), downloads a newer signed build in the background, and installs it when the app
//! quits, or at once when the user asks to restart.
//!
//! With "Check for updates when the computer starts" on, the app is registered to start at login
//! with [`BACKGROUND_FLAG`]. Started that way it opens no window and does not start the daemon:
//! it checks once, installs a newer build if there is one (without starting it), and exits.
//!
//! The schedule lives in the interface's `settings` document (see `store.rs`); the app reads it
//! at startup, before any window opens, and the interface passes changes with
//! `update_set_schedule`.
//!
//! Each channel's feed is the `latest.json` asset of its newest GitHub Release: main follows
//! stable releases (`vX.Y.Z`), experimental follows `vX.Y.N-experimental` pre-releases. The
//! signature in the feed is checked against the public key in `tauri.conf.json`.
//!
//! A build belongs to the channel its version names (`-experimental` or not), so it is known
//! after a restart. Within its channel the updater never downgrades. Once the user picks the
//! other channel the next check targets that channel's newest release even when its version
//! number is lower: it is offered, not downloaded, and installs only when the user confirms
//! ([`update_switch_install`]). The installed build then belongs to the new channel and the
//! normal rules resume.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, Runtime};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Notify;

/// The repository whose releases carry the update feeds.
const REPOSITORY: &str = "Densetsu152637/Imperium-App";
/// How long after startup the first check runs, so it does not compete with opening the window.
const FIRST_CHECK_AFTER: Duration = Duration::from_secs(20);
/// How long to wait before trying again after a check failed.
const RETRY_AFTER: Duration = Duration::from_secs(60 * 60);
/// The longest single wait, so a computer that slept still checks soon after it wakes.
const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
/// The intervals the user can choose, in days.
const INTERVALS: [u32; 3] = [1, 7, 28];
const DAY_SECS: u64 = 24 * 60 * 60;
/// The argument the login entry starts the app with: check, install, and exit, with no window.
pub const BACKGROUND_FLAG: &str = "--background-update";
/// The login entry's name; distinct from the `Imperium` entry `imperium daemon autostart` makes.
pub const LOGIN_ENTRY: &str = "Imperium update check";
/// The event that carries every status change to the interface.
const STATUS_EVENT: &str = "update://status";
/// Marks experimental versions and the tags of experimental releases.
const EXPERIMENTAL_MARK: &str = "-experimental";

/// The release line an install follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Main,
    Experimental,
}

impl Channel {
    /// The channel a build was released on, which is the one it follows until the user changes it.
    fn of_version(version: &str) -> Self {
        if version.contains(EXPERIMENTAL_MARK) {
            Self::Experimental
        } else {
            Self::Main
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Self::Main => "stable",
            Self::Experimental => "experimental",
        }
    }

    fn follows(self, release: &Release) -> bool {
        let experimental = release.tag_name.contains(EXPERIMENTAL_MARK);
        match self {
            Self::Main => !release.prerelease && !experimental,
            Self::Experimental => experimental,
        }
    }
}

/// Whether `remote` is offered to a build at `current`. Within a channel only a newer version is;
/// when the user has chosen the other channel (`switching`), the channel's latest build is,
/// whatever its number, unless it is the build already installed.
///
/// A switch also requires the offered version to belong to `channel`: the feed's version string
/// is not covered by its signature, so a feed claiming another channel's version is refused.
fn offers(switching: bool, channel: Channel, current: &Version, remote: &Version) -> bool {
    if switching {
        remote != current && Channel::of_version(&remote.to_string()) == channel
    } else {
        remote > current
    }
}

/// What a check found, without the build itself.
enum Found<'a> {
    Empty,
    Current,
    Newer { current: &'a str, version: &'a str },
}

/// What a check does with what it found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Plan {
    NoRelease,
    UpToDate,
    /// Offer the cross-channel build and wait for confirmation: it is never downloaded, and
    /// never put where an install on quit would find it.
    Confirm {
        older: bool,
    },
    /// The build is already downloaded and waiting.
    AlreadyDownloaded,
    Download,
}

fn plan(switching: bool, downloaded: Option<&str>, found: &Found) -> Plan {
    match found {
        Found::Empty => Plan::NoRelease,
        Found::Current => Plan::UpToDate,
        Found::Newer { current, version } if switching => Plan::Confirm {
            older: is_older(current, version),
        },
        Found::Newer { version, .. } if downloaded == Some(*version) => Plan::AlreadyDownloaded,
        Found::Newer { .. } => Plan::Download,
    }
}

/// What a check does when the channel's newest feed has no build for this platform.
#[derive(Debug, PartialEq, Eq)]
enum MissingPlatform {
    /// Stay on the installed build, which is up to date as far as the channel goes.
    Current,
    /// Report the check as failed with this message.
    Error(String),
}

/// An experimental release gains each OS once that OS's build passed CI, so its feed may not
/// have this platform yet, and it never has Intel Macs: an install following experimental stays
/// on its build. A switch to experimental has no build to offer here, and a main release that
/// leaves out a platform is a release defect, so both stay visible as errors.
fn missing_platform(channel: Channel, switching: bool) -> MissingPlatform {
    match (channel, switching) {
        (Channel::Experimental, false) => MissingPlatform::Current,
        (Channel::Experimental, true) => MissingPlatform::Error(
            "The experimental channel has no build for this platform".to_owned(),
        ),
        (Channel::Main, _) => MissingPlatform::Error(
            "Checking for updates failed: the main release has no build for this platform"
                .to_owned(),
        ),
    }
}

/// Whether `remote` has a lower version than `current`, so installing it is a downgrade by
/// number. Unparsable versions are not called older.
fn is_older(current: &str, remote: &str) -> bool {
    match (Version::parse(current), Version::parse(remote)) {
        (Ok(current), Ok(remote)) => remote < current,
        _ => false,
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UpdateState {
    Idle,
    Checking,
    UpToDate,
    /// The chosen channel (the status's `channel`) has no release with an update feed yet.
    NoRelease,
    /// The chosen channel is not the installed build's: its latest build waits for the user's
    /// confirmation before it is downloaded and installed.
    SwitchAvailable {
        version: String,
        /// Whether `version` is lower than the installed one.
        older: bool,
        notes: Option<String>,
    },
    Downloading {
        version: String,
    },
    Ready {
        version: String,
        notes: Option<String>,
    },
    Failed {
        message: String,
    },
}

/// When the app checks on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Schedule {
    /// Days between automatic checks: 1, 7, or 28.
    interval_days: u32,
    /// Check (and install) when the user logs in to the computer.
    at_login: bool,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            interval_days: 1,
            at_login: false,
        }
    }
}

impl Schedule {
    fn new(interval_days: u32, at_login: bool) -> Self {
        let interval_days = if INTERVALS.contains(&interval_days) {
            interval_days
        } else {
            Self::default().interval_days
        };
        Self {
            interval_days,
            at_login,
        }
    }

    /// The schedule saved in the interface's settings document, or the default.
    fn saved() -> Self {
        let Some(text) = crate::store::store_read("settings".into()).ok().flatten() else {
            return Self::default();
        };
        let Ok(settings) = serde_json::from_str::<serde_json::Value>(&text) else {
            return Self::default();
        };
        let days = settings["updateIntervalDays"]
            .as_u64()
            .and_then(|days| u32::try_from(days).ok())
            .unwrap_or(Self::default().interval_days);
        let at_login = settings["checkUpdatesAtLogin"].as_bool().unwrap_or(false);
        Self::new(days, at_login)
    }

    fn interval(self) -> Duration {
        Duration::from_secs(u64::from(self.interval_days) * DAY_SECS)
    }
}

/// What the interface shows about updates.
#[derive(Clone, Debug, Serialize)]
pub struct UpdateStatus {
    current_version: String,
    /// The channel updates come from; it differs from `installed_channel` while a switch waits.
    channel: Channel,
    /// The channel the installed build was released on.
    installed_channel: Channel,
    /// Whether the app checks on its own; development builds only check when asked.
    automatic: bool,
    #[serde(flatten)]
    schedule: Schedule,
    /// When the last successful check finished, in milliseconds since the Unix epoch.
    last_checked_ms: Option<u64>,
    /// When the next automatic check is due, in milliseconds since the Unix epoch.
    next_check_ms: Option<u64>,
    #[serde(flatten)]
    state: UpdateState,
}

/// The saved channel choice and when the last successful check ran.
#[derive(Default, Serialize, Deserialize)]
struct Preferences {
    /// Absent until the user picks one: the build's own channel applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    channel: Option<Channel>,
    /// Seconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_checked: Option<u64>,
}

pub struct Updater {
    inner: Mutex<Inner>,
    check_requested: Notify,
    /// The schedule changed: the wait for the next check starts over.
    schedule_changed: Notify,
    /// Held for a whole check, so a check the user asks for never overlaps a scheduled one.
    checking: tokio::sync::Mutex<()>,
}

struct Inner {
    channel: Channel,
    schedule: Schedule,
    /// Seconds since the Unix epoch.
    last_checked: Option<u64>,
    /// After a failed check: when to try again (seconds since the Unix epoch).
    retry_at: Option<u64>,
    state: UpdateState,
    /// A downloaded update waiting to be installed.
    ready: Option<(Update, Vec<u8>)>,
    /// A cross-channel build found but not yet confirmed or downloaded.
    switch: Option<Update>,
}

impl Updater {
    fn status<R: Runtime>(&self, app: &AppHandle<R>) -> UpdateStatus {
        let inner = self.inner.lock().expect("updater state");
        UpdateStatus {
            current_version: app.package_info().version.to_string(),
            channel: inner.channel,
            installed_channel: installed_channel(app),
            automatic: automatic(),
            schedule: inner.schedule,
            last_checked_ms: inner.last_checked.map(|secs| secs * 1000),
            next_check_ms: automatic().then(|| inner.next_check() * 1000),
            state: inner.state.clone(),
        }
    }

    fn set_state<R: Runtime>(&self, app: &AppHandle<R>, state: UpdateState) {
        self.inner.lock().expect("updater state").state = state;
        let _ = app.emit(STATUS_EVENT, self.status(app));
    }
}

impl Inner {
    /// When the next automatic check is due (seconds since the Unix epoch): an interval after
    /// the last successful check, or the retry time after a failure; now if it never ran.
    fn next_check(&self) -> u64 {
        let due = self
            .last_checked
            .map_or(0, |last| last + self.schedule.interval().as_secs());
        self.retry_at.unwrap_or(due)
    }
}

/// The channel the running build was released on.
fn installed_channel<R: Runtime>(app: &AppHandle<R>) -> Channel {
    Channel::of_version(&app.package_info().version.to_string())
}

fn automatic() -> bool {
    !cfg!(debug_assertions)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Whether this run was started at login to check for updates in the background.
pub fn background() -> bool {
    std::env::args().any(|arg| arg == BACKGROUND_FLAG)
}

fn read_preferences<R: Runtime>(app: &AppHandle<R>) -> Preferences {
    preferences_file(app)
        .and_then(|file| std::fs::read(file).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_preferences<R: Runtime>(
    app: &AppHandle<R>,
    change: impl FnOnce(&mut Preferences),
) -> Result<(), String> {
    let mut preferences = read_preferences(app);
    change(&mut preferences);
    let Some(file) = preferences_file(app) else {
        return Ok(());
    };
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let bytes = serde_json::to_vec(&preferences).map_err(|error| error.to_string())?;
    std::fs::write(file, bytes).map_err(|error| error.to_string())
}

/// Registers or removes the login entry to match the schedule. Development builds never
/// register themselves.
fn sync_login_entry<R: Runtime>(app: &AppHandle<R>, at_login: bool) -> Result<(), String> {
    if !automatic() {
        return Ok(());
    }
    let launcher = app.autolaunch();
    let enabled = launcher.is_enabled().unwrap_or(false);
    let result = match (at_login, enabled) {
        (true, false) => launcher.enable(),
        (false, true) => launcher.disable(),
        _ => Ok(()),
    };
    result.map_err(|error| format!("Could not change the login entry: {error}"))
}

/// `update.channel`, the value `imperium update` reads too, when something set it. The desktop's
/// `main` is its `stable`.
fn shared_channel() -> Option<Channel> {
    let paths = imperium_config::Paths::from_env().ok()?;
    let config = imperium_config::load(&paths, None, std::env::vars()).ok()?;
    let source = config.explain("update.channel")?.source?;
    if matches!(source, imperium_config::Source::Default) {
        return None;
    }
    Some(match config.settings().ok()?.update.channel {
        imperium_config::UpdateChannel::Stable => Channel::Main,
        imperium_config::UpdateChannel::Experimental => Channel::Experimental,
    })
}

/// Saves `channel` as `update.channel` in the user's config file, without a daemon.
fn save_shared_channel(channel: Channel) -> Result<(), String> {
    let paths = imperium_config::Paths::from_env().map_err(|error| error.to_string())?;
    let value = serde_json::Value::from(channel.setting());
    imperium_config::set_user_setting(&paths, "update.channel", &value, std::env::vars())
        .map(drop)
        .map_err(|error| error.to_string())
}

/// The channel to follow, and the desktop's own earlier choice when it still has to be carried
/// over into `update.channel`.
fn starting_channel(
    shared: Option<Channel>,
    saved: Option<Channel>,
    version: &str,
) -> (Channel, Option<Channel>) {
    match (shared, saved) {
        (Some(shared), _) => (shared, None),
        (None, Some(saved)) => (saved, Some(saved)),
        (None, None) => (Channel::of_version(version), None),
    }
}

fn preferences_file<R: Runtime>(app: &AppHandle<R>) -> Option<PathBuf> {
    app.path()
        .app_config_dir()
        .ok()
        .map(|dir| dir.join("update.json"))
}

/// Registers the updater state and starts the scheduled checks.
pub fn setup<R: Runtime>(app: &AppHandle<R>) {
    let version = app.package_info().version.to_string();
    let saved = read_preferences(app);
    let (channel, carry) = starting_channel(shared_channel(), saved.channel, &version);
    // Once: the desktop's own saved choice goes away when `update.channel` holds it.
    let carried = carry.map_or(Ok(()), save_shared_channel);
    match carried {
        Ok(()) if saved.channel.is_some() => {
            if let Err(error) = write_preferences(app, |saved| saved.channel = None) {
                eprintln!("{error}");
            }
        }
        Ok(()) => {}
        Err(error) => eprintln!("Could not save the update channel: {error}"),
    }
    let schedule = Schedule::saved();
    app.manage(Updater {
        inner: Mutex::new(Inner {
            channel,
            schedule,
            last_checked: saved.last_checked,
            retry_at: None,
            state: UpdateState::Idle,
            ready: None,
            switch: None,
        }),
        check_requested: Notify::new(),
        schedule_changed: Notify::new(),
        checking: tokio::sync::Mutex::new(()),
    });
    if let Err(error) = sync_login_entry(app, schedule.at_login) {
        eprintln!("{error}");
    }

    let app = app.clone();
    if background() {
        tauri::async_runtime::spawn(async move {
            check_in_background(&app).await;
            app.exit(0);
        });
        return;
    }
    tauri::async_runtime::spawn(async move {
        let updater = app.state::<Updater>();
        if !automatic() {
            loop {
                updater.check_requested.notified().await;
                check(&app).await;
            }
        }
        let mut first = true;
        loop {
            // Waits in steps, measured against the clock, so time asleep counts.
            loop {
                let next = updater.inner.lock().expect("updater state").next_check();
                let mut wait = Duration::from_secs(next.saturating_sub(now_secs()));
                if first {
                    wait = wait.max(FIRST_CHECK_AFTER);
                    first = false;
                }
                if wait.is_zero() {
                    break;
                }
                tokio::select! {
                    () = tokio::time::sleep(wait.min(LONGEST_WAIT)) => {}
                    () = updater.check_requested.notified() => break,
                    () = updater.schedule_changed.notified() => {}
                }
            }
            check(&app).await;
        }
    });
}

/// The login run: checks once and installs a newer build without starting it. The daemon is
/// stopped first only if it is the bundled one and an update is about to replace it.
async fn check_in_background<R: Runtime>(app: &AppHandle<R>) {
    check(app).await;
    let updater = app.state::<Updater>();
    let ready = updater.inner.lock().expect("updater state").ready.take();
    if let Some((update, bytes)) = ready {
        crate::daemon::stop_bundled(app).await;
        if let Err(error) = update.restart_after_install(false).install(bytes) {
            eprintln!("Installing the update failed: {error}");
        }
    }
}

/// Installs a downloaded update as the app exits, without starting it again.
pub fn install_on_exit<R: Runtime>(app: &AppHandle<R>) {
    let Some(updater) = app.try_state::<Updater>() else {
        return;
    };
    let ready = updater.inner.lock().expect("updater state").ready.take();
    if let Some((update, bytes)) = ready {
        crate::daemon::stop_bundled_blocking(app);
        let _ = update.restart_after_install(false).install(bytes);
    }
}

async fn check<R: Runtime>(app: &AppHandle<R>) {
    let updater = app.state::<Updater>();
    let _checking = updater.checking.lock().await;
    // `imperium config set` may have changed the channel since the last check.
    let shared = shared_channel();
    let (channel, downloaded) = {
        let mut inner = updater.inner.lock().expect("updater state");
        if let Some(shared) = shared.filter(|shared| *shared != inner.channel) {
            inner.channel = shared;
            inner.ready = None;
            inner.switch = None;
        }
        let downloaded = inner
            .ready
            .as_ref()
            .map(|(update, _)| update.version.clone());
        (inner.channel, downloaded)
    };
    updater.set_state(app, UpdateState::Checking);
    let switching = channel != installed_channel(app);
    let found = find(app, channel, switching).await;
    {
        // A check that reached the feed counts, whatever the download does next.
        let mut inner = updater.inner.lock().expect("updater state");
        if found.is_ok() {
            let now = now_secs();
            inner.last_checked = Some(now);
            inner.retry_at = None;
            drop(inner);
            if let Err(error) = write_preferences(app, |saved| saved.last_checked = Some(now)) {
                eprintln!("Could not save when updates were checked: {error}");
            }
        } else {
            inner.retry_at = Some(now_secs() + RETRY_AFTER.as_secs());
        }
    }
    let feed = match found {
        Ok(feed) => feed,
        Err(message) => {
            updater.set_state(app, UpdateState::Failed { message });
            return;
        }
    };
    // The channel changed while the check ran: this result is stale, and the change started a
    // new check, so it is dropped.
    let fresh = || updater.inner.lock().expect("updater state").channel == channel;
    if !fresh() {
        return;
    }
    let seen = match &feed {
        Feed::Empty => Found::Empty,
        Feed::Current => Found::Current,
        Feed::Newer(update) => Found::Newer {
            current: &update.current_version,
            version: &update.version,
        },
    };
    let plan = plan(switching, downloaded.as_deref(), &seen);
    let state = match (plan, feed) {
        (Plan::NoRelease | Plan::UpToDate, _) => {
            let mut inner = updater.inner.lock().expect("updater state");
            inner.ready = None;
            inner.switch = None;
            if plan == Plan::NoRelease {
                UpdateState::NoRelease
            } else {
                UpdateState::UpToDate
            }
        }
        (Plan::Confirm { older }, Feed::Newer(update)) => {
            let state = UpdateState::SwitchAvailable {
                version: update.version.clone(),
                older,
                notes: update.body.clone(),
            };
            let mut inner = updater.inner.lock().expect("updater state");
            inner.ready = None;
            inner.switch = Some(*update);
            state
        }
        (Plan::AlreadyDownloaded, Feed::Newer(update)) => UpdateState::Ready {
            version: update.version,
            notes: update.body,
        },
        (_, Feed::Newer(update)) => {
            updater.inner.lock().expect("updater state").switch = None;
            updater.set_state(
                app,
                UpdateState::Downloading {
                    version: update.version.clone(),
                },
            );
            match update.download(|_, _| {}, || {}).await {
                Ok(bytes) if fresh() => {
                    let state = UpdateState::Ready {
                        version: update.version.clone(),
                        notes: update.body.clone(),
                    };
                    updater.inner.lock().expect("updater state").ready = Some((*update, bytes));
                    state
                }
                Ok(_) => return,
                Err(error) => UpdateState::Failed {
                    message: format!("Downloading {} failed: {error}", update.version),
                },
            }
        }
        (_, _) => return,
    };
    updater.set_state(app, state);
}

/// What a channel's feed offers the installed build.
enum Feed {
    /// The channel has no release, or its release has no update feed.
    Empty,
    /// The channel's latest build is not an update for this build.
    Current,
    /// A build to install.
    Newer(Box<Update>),
}

/// The build `channel`'s feed offers: newer within the installed build's channel, the latest
/// whatever its number when `switching` to the other channel.
///
/// The feed and the installer are fetched through the GitHub API's asset URLs rather than the
/// `github.com/.../releases/download` links in `latest.json`: the API serves the same files with
/// `Accept: application/octet-stream`, and keeps working when the download links do not (they
/// have returned 504 for hours at a time).
async fn find<R: Runtime>(
    app: &AppHandle<R>,
    channel: Channel,
    switching: bool,
) -> Result<Feed, String> {
    let Some(release) = newest_release(channel).await? else {
        return Ok(Feed::Empty);
    };
    let Some(feed) = release.asset("latest.json") else {
        return Ok(Feed::Empty);
    };
    let checked = app
        .updater_builder()
        .endpoints(vec![feed.url.clone()])
        .and_then(|builder| builder.header("Accept", "application/octet-stream"))
        .and_then(|builder| builder.header("User-Agent", "imperium-desktop"))
        .map(|builder| {
            builder.version_comparator(move |current, remote| {
                offers(switching, channel, &current, &remote.version)
            })
        })
        .and_then(|builder| builder.build())
        .map_err(|error| error.to_string())?
        .check()
        .await;
    let update = match checked {
        Ok(update) => update,
        Err(
            tauri_plugin_updater::Error::TargetNotFound(_)
            | tauri_plugin_updater::Error::TargetsNotFound(_),
        ) => {
            return match missing_platform(channel, switching) {
                MissingPlatform::Current => Ok(Feed::Current),
                MissingPlatform::Error(message) => Err(message),
            };
        }
        Err(error) => return Err(format!("Checking for updates failed: {error}")),
    };
    let Some(mut update) = update else {
        return Ok(Feed::Current);
    };
    // The installer the feed names, by file name, from the same release.
    let file = update
        .download_url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .map(str::to_owned);
    if let Some(asset) = file.and_then(|file| release.asset(&file)) {
        update.download_url = asset.url.clone();
    }
    Ok(Feed::Newer(Box::new(update)))
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

impl Release {
    fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    /// The API URL, which serves the file's bytes to `Accept: application/octet-stream`.
    url: tauri::Url,
}

/// The channel's newest release, or `None` when the channel has none yet.
async fn newest_release(channel: Channel) -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases?per_page=30");
    let response = reqwest::Client::new()
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "imperium-desktop")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| format!("Listing releases failed: {error}"))?;
    let releases: Vec<Release> = serde_json::from_slice(
        &response
            .bytes()
            .await
            .map_err(|error| format!("Listing releases failed: {error}"))?,
    )
    .map_err(|error| format!("Unexpected release listing: {error}"))?;
    // Releases are listed newest first.
    Ok(releases
        .into_iter()
        .find(|release| !release.draft && channel.follows(release)))
}

#[tauri::command]
pub fn update_status<R: Runtime>(
    app: AppHandle<R>,
    updater: tauri::State<'_, Updater>,
) -> UpdateStatus {
    updater.status(&app)
}

/// Starts a check now; the result arrives as a status event.
#[tauri::command]
pub fn update_check(updater: tauri::State<'_, Updater>) {
    updater.check_requested.notify_one();
}

/// Applies the schedule the user chose: how often to check, and whether to check when the
/// computer starts (registering or removing the login entry). The interface saves the choice in
/// its settings document, where the app reads it at the next start.
#[tauri::command]
pub fn update_set_schedule<R: Runtime>(
    app: AppHandle<R>,
    updater: tauri::State<'_, Updater>,
    interval_days: u32,
    at_login: bool,
) -> Result<UpdateStatus, String> {
    let schedule = Schedule::new(interval_days, at_login);
    let changed = {
        let mut inner = updater.inner.lock().expect("updater state");
        let changed = inner.schedule != schedule;
        inner.schedule = schedule;
        changed
    };
    if changed {
        updater.schedule_changed.notify_one();
    }
    sync_login_entry(&app, schedule.at_login)?;
    let status = updater.status(&app);
    let _ = app.emit(STATUS_EVENT, status.clone());
    Ok(status)
}

/// Switches channel, saves the choice, and checks the new channel.
#[tauri::command]
pub fn update_set_channel<R: Runtime>(
    app: AppHandle<R>,
    updater: tauri::State<'_, Updater>,
    channel: Channel,
) -> Result<UpdateStatus, String> {
    save_shared_channel(channel)?;
    {
        let mut inner = updater.inner.lock().expect("updater state");
        inner.channel = channel;
        inner.ready = None;
        inner.switch = None;
        inner.state = UpdateState::Idle;
    }
    updater.check_requested.notify_one();
    Ok(updater.status(&app))
}

/// Downloads the cross-channel build the last check found, which the user has confirmed, then
/// installs it and starts it. The installed build then belongs to the new channel.
#[tauri::command]
pub async fn update_switch_install<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    let updater = app.state::<Updater>();
    let _checking = updater.checking.lock().await;
    let found = updater.inner.lock().expect("updater state").switch.take();
    let Some(update) = found else {
        return Err("Check for updates first: no build to switch to is waiting.".into());
    };
    let version = update.version.clone();
    updater.set_state(
        &app,
        UpdateState::Downloading {
            version: version.clone(),
        },
    );
    let bytes = match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => bytes,
        Err(error) => {
            let message = format!("Downloading {version} failed: {error}");
            // The offer stays, so the Install button is still there to retry; the error reaches
            // the interface through this command's result.
            let state = UpdateState::SwitchAvailable {
                version,
                older: is_older(&update.current_version, &update.version),
                notes: update.body.clone(),
            };
            updater.inner.lock().expect("updater state").switch = Some(update);
            updater.set_state(&app, state);
            return Err(message);
        }
    };
    updater.inner.lock().expect("updater state").ready = Some((update, bytes));
    crate::daemon::stop_bundled(&app).await;
    let installed = install_and_restart(&app, &updater);
    if let Err(message) = &installed {
        updater.set_state(
            &app,
            UpdateState::Failed {
                message: message.clone(),
            },
        );
    }
    installed
}

/// Installs the downloaded update and starts the new version.
#[tauri::command]
pub async fn update_restart<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    // The new version starts its own daemon.
    crate::daemon::stop_bundled(&app).await;
    install_and_restart(&app, &app.state::<Updater>())
}

/// Checks the channel now and, when it offers a newer build, downloads and installs it and
/// starts the new version. Returns the status when there is nothing to install, or when the
/// build is on the other channel and waits for the user's confirmation.
#[tauri::command]
pub async fn update_install_now<R: Runtime>(app: AppHandle<R>) -> Result<UpdateStatus, String> {
    check(&app).await;
    let updater = app.state::<Updater>();
    let status = updater.status(&app);
    match status.state {
        UpdateState::Ready { .. } => {
            crate::daemon::stop_bundled(&app).await;
            install_and_restart(&app, &updater).map(|()| status)
        }
        UpdateState::Failed { message } => Err(message),
        _ => Ok(status),
    }
}

fn install_and_restart<R: Runtime>(app: &AppHandle<R>, updater: &Updater) -> Result<(), String> {
    let ready = updater.inner.lock().expect("updater state").ready.take();
    let Some((update, bytes)) = ready else {
        return Err("No update has been downloaded.".into());
    };
    // On Windows the installer takes over here and starts the new version itself.
    update.install(bytes).map_err(|error| error.to_string())?;
    app.restart()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease,
            assets: Vec::new(),
        }
    }

    #[test]
    fn the_next_check_is_an_interval_after_the_last_success() {
        let inner = |days, last_checked, retry_at| Inner {
            channel: Channel::Main,
            schedule: Schedule::new(days, false),
            last_checked,
            retry_at,
            state: UpdateState::Idle,
            ready: None,
            switch: None,
        };
        // Never checked: due at once.
        assert_eq!(inner(1, None, None).next_check(), 0);
        assert_eq!(inner(1, Some(1000), None).next_check(), 1000 + DAY_SECS);
        assert_eq!(inner(7, Some(1000), None).next_check(), 1000 + 7 * DAY_SECS);
        assert_eq!(
            inner(28, Some(1000), None).next_check(),
            1000 + 28 * DAY_SECS
        );
        // A failed check retries sooner than the interval would.
        assert_eq!(inner(7, Some(1000), Some(5000)).next_check(), 5000);
    }

    #[test]
    fn only_offered_intervals_are_kept() {
        assert_eq!(Schedule::new(7, true).interval_days, 7);
        assert_eq!(Schedule::new(3, false).interval_days, 1);
        assert_eq!(Schedule::new(0, false).interval_days, 1);
    }

    #[test]
    fn older_preference_files_still_load() {
        let old: Preferences = serde_json::from_str(r#"{"channel":"experimental"}"#).unwrap();
        assert_eq!(old.channel, Some(Channel::Experimental));
        assert_eq!(old.last_checked, None);
        let empty: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.channel, None);
    }

    #[test]
    fn a_build_follows_the_channel_it_was_released_on() {
        assert_eq!(Channel::of_version("0.1.0"), Channel::Main);
        assert_eq!(Channel::of_version("0.2.0-beta.1"), Channel::Main);
        assert_eq!(
            Channel::of_version("0.1.4-experimental"),
            Channel::Experimental
        );
    }

    #[test]
    fn each_channel_follows_its_own_releases() {
        let stable = release("v0.1.0", false);
        let beta = release("v0.2.0-beta.1", true);
        let experimental = release("v0.1.4-experimental", true);
        assert!(Channel::Main.follows(&stable));
        assert!(!Channel::Main.follows(&beta));
        assert!(!Channel::Main.follows(&experimental));
        assert!(Channel::Experimental.follows(&experimental));
        assert!(!Channel::Experimental.follows(&stable));
    }

    fn version(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn switching_from_experimental_to_main_offers_the_lower_numbered_build() {
        let installed = version("0.2.163-experimental");
        let main = version("0.2.0");
        assert_eq!(
            Channel::of_version("0.2.163-experimental"),
            Channel::Experimental
        );
        // The chosen channel (main) differs from the installed one, so the build is offered.
        assert!(offers(true, Channel::Main, &installed, &main));
        assert!(is_older("0.2.163-experimental", "0.2.0"));
        // Without the switch the same build is not offered: the old no-downgrade behaviour.
        assert!(!offers(false, Channel::Main, &installed, &main));
    }

    #[test]
    fn switching_from_main_to_experimental_offers_the_latest_build() {
        let exp = Channel::Experimental;
        assert!(offers(
            true,
            exp,
            &version("0.2.0"),
            &version("0.2.163-experimental")
        ));
        // Also when the experimental build's number is lower than main's.
        assert!(offers(
            true,
            exp,
            &version("0.3.0"),
            &version("0.2.163-experimental")
        ));
        assert!(!is_older("0.2.0", "0.2.163-experimental"));
        assert!(is_older("0.3.0", "0.2.163-experimental"));
    }

    #[test]
    fn a_switch_does_not_offer_the_build_already_installed() {
        let installed = version("0.2.0");
        assert!(!offers(true, Channel::Main, &installed, &installed));
    }

    #[test]
    fn within_a_channel_the_updater_never_downgrades() {
        let installed = version("0.2.163-experimental");
        assert!(!offers(false, Channel::Main, &installed, &version("0.2.0")));
        assert!(!offers(
            false,
            Channel::Main,
            &installed,
            &version("0.2.150-experimental")
        ));
        assert!(!offers(false, Channel::Main, &installed, &installed));
        assert!(offers(
            false,
            Channel::Main,
            &installed,
            &version("0.2.164-experimental")
        ));
        assert!(offers(
            false,
            Channel::Main,
            &version("0.2.0"),
            &version("0.2.1")
        ));
        assert!(!offers(
            false,
            Channel::Main,
            &version("0.2.1"),
            &version("0.2.0")
        ));
    }

    #[test]
    fn the_switch_completes_once_the_other_channels_build_is_installed() {
        // The running build now carries the new channel's version, so it matches the saved
        // choice and the no-downgrade rule applies again.
        assert_eq!(Channel::of_version("0.2.0"), Channel::Main);
        assert!(!offers(
            false,
            Channel::Main,
            &version("0.2.0"),
            &version("0.1.9")
        ));
    }

    #[test]
    fn a_channel_with_no_release_follows_nothing() {
        let releases = [release("v0.2.0", false), release("v0.2.0-beta.1", true)];
        assert!(
            !releases
                .iter()
                .any(|release| Channel::Experimental.follows(release))
        );
        assert!(
            !releases[1..]
                .iter()
                .any(|release| Channel::Main.follows(release))
        );
    }

    #[test]
    fn a_switch_refuses_a_version_that_belongs_to_another_channel() {
        // The feed's version string is not signed: an experimental feed claiming 0.1.0, or a
        // main feed claiming an experimental version, is not offered.
        assert!(!offers(
            true,
            Channel::Experimental,
            &version("0.2.0"),
            &version("0.1.0")
        ));
        assert!(!offers(
            true,
            Channel::Main,
            &version("0.2.163-experimental"),
            &version("0.2.164-experimental")
        ));
    }

    #[test]
    fn a_switch_is_confirmed_and_never_downloaded_or_made_ready() {
        let newer = Found::Newer {
            current: "0.2.163-experimental",
            version: "0.2.0",
        };
        assert_eq!(plan(true, None, &newer), Plan::Confirm { older: true });
        // Even when a build with that version was already downloaded.
        assert_eq!(
            plan(true, Some("0.2.0"), &newer),
            Plan::Confirm { older: true }
        );
        let higher = Found::Newer {
            current: "0.2.0",
            version: "0.2.164-experimental",
        };
        assert_eq!(plan(true, None, &higher), Plan::Confirm { older: false });
        // Within a channel the build downloads, or is already downloaded.
        assert_eq!(plan(false, None, &higher), Plan::Download);
        assert_eq!(
            plan(false, Some("0.2.164-experimental"), &higher),
            Plan::AlreadyDownloaded
        );
        assert_eq!(plan(true, None, &Found::Empty), Plan::NoRelease);
        assert_eq!(plan(false, None, &Found::Current), Plan::UpToDate);
    }

    #[test]
    fn unparsable_versions_are_not_called_older() {
        assert!(!is_older("garbage", "0.1.0"));
        assert!(!is_older("0.1.0", "garbage"));
    }

    #[test]
    fn a_platform_missing_from_the_feed_is_current_only_when_following_experimental() {
        assert_eq!(
            missing_platform(Channel::Experimental, false),
            MissingPlatform::Current
        );
        assert!(matches!(
            missing_platform(Channel::Experimental, true),
            MissingPlatform::Error(_)
        ));
        assert!(matches!(
            missing_platform(Channel::Main, false),
            MissingPlatform::Error(_)
        ));
        assert!(matches!(
            missing_platform(Channel::Main, true),
            MissingPlatform::Error(_)
        ));
    }
}

#[cfg(test)]
mod shared_channel_tests {
    use super::*;

    #[test]
    fn the_setting_wins_and_an_earlier_choice_is_carried_over_once() {
        let experimental = Some(Channel::Experimental);
        assert_eq!(
            starting_channel(Some(Channel::Main), experimental, "1.0.0"),
            (Channel::Main, None)
        );
        assert_eq!(
            starting_channel(None, experimental, "1.0.0"),
            (Channel::Experimental, experimental)
        );
        assert_eq!(
            starting_channel(None, None, "1.0.0-experimental.1"),
            (Channel::Experimental, None)
        );
        assert_eq!(Channel::Main.setting(), "stable");
    }
}
