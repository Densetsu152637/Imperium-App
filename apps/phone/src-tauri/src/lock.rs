//! The app lock: with it on, the calls that act on a computer wait for the phone's own
//! fingerprint, face or screen lock. The gate is in [`crate::bridge::Bridge::call`], before the
//! call is queued, so the page cannot skip it and the call's time limit does not run while the
//! prompt is open. A success counts for [`GRACE`]; it is kept in memory only, so a restart asks
//! again. The switch is a file in the app's data folder, not in web storage, and is on unless
//! that file says `off`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use futures_util::future::BoxFuture;

use crate::bridge::{BridgeError, ErrorKind};

/// How long one authentication counts.
const GRACE: Duration = Duration::from_secs(5 * 60);

/// The calls that act on a computer.
const GATED: [&str; 10] = [
    "environments.agent_pause",
    "environments.agent_resume",
    "initiative.start",
    "initiative.dismiss",
    "approvals.respond",
    "session.send",
    "session.answer",
    "session.control",
    "session.create",
    "session.agent_ask",
];

const FILE: &str = "app-lock";

/// Why the user was not authenticated. Either way nothing is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
// The e2e build's authenticator never refuses.
#[cfg_attr(feature = "e2e", allow(dead_code))]
pub enum AuthError {
    /// The phone has no screen lock or biometric to ask for.
    NotSetUp,
    /// The user cancelled or failed, or the prompt could not be shown.
    Refused,
}

impl From<AuthError> for BridgeError {
    fn from(error: AuthError) -> Self {
        let message = match error {
            AuthError::NotSetUp => {
                "set up a screen lock or a fingerprint or face unlock on this phone, then try \
                 again; nothing was done"
            }
            AuthError::Refused => "the phone was not unlocked, so nothing was done",
        };
        BridgeError::new(ErrorKind::Locked, message)
    }
}

/// Asks the person holding the phone to prove it is theirs.
pub trait Authenticator: Send + Sync {
    fn authenticate(&self) -> BoxFuture<'_, Result<(), AuthError>>;
}

/// Reads both clocks: the monotonic one stops while some phones sleep, the wall clock can be set.
pub type Clock = Box<dyn Fn() -> (Instant, SystemTime) + Send + Sync>;

struct State {
    enabled: bool,
    /// When the user last authenticated.
    since: Option<(Instant, SystemTime)>,
}

pub struct AppLock {
    authenticator: Arc<dyn Authenticator>,
    path: PathBuf,
    clock: Clock,
    state: Mutex<State>,
    /// Held while a prompt is open, so calls that wait together ask once.
    prompt: tokio::sync::Mutex<()>,
}

impl AppLock {
    /// Reads the switch in `dir`. Anything but a file saying `off` leaves the lock on.
    pub fn open(dir: &Path, authenticator: Arc<dyn Authenticator>) -> Self {
        Self::with_clock(
            dir,
            authenticator,
            Box::new(|| (Instant::now(), SystemTime::now())),
        )
    }

    pub fn with_clock(dir: &Path, authenticator: Arc<dyn Authenticator>, clock: Clock) -> Self {
        let path = dir.join(FILE);
        let enabled = fs::read_to_string(&path).map_or(true, |text| text.trim() != "off");
        AppLock {
            authenticator,
            path,
            clock,
            state: Mutex::new(State {
                enabled,
                since: None,
            }),
            prompt: tokio::sync::Mutex::new(()),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn enabled(&self) -> bool {
        self.state().enabled
    }

    fn open_now(&self) -> bool {
        let state = self.state();
        if !state.enabled {
            return true;
        }
        let (instant, wall) = (self.clock)();
        state.since.is_some_and(|(then, then_wall)| {
            // A wall clock that went backwards is an error here, and counts as expired.
            instant.saturating_duration_since(then) <= GRACE
                && wall
                    .duration_since(then_wall)
                    .is_ok_and(|elapsed| elapsed <= GRACE)
        })
    }

    /// Returns once `method` may be sent.
    pub async fn check(&self, method: &str) -> Result<(), BridgeError> {
        if !GATED.contains(&method) || self.open_now() {
            return Ok(());
        }
        let _prompt = self.prompt.lock().await;
        if self.open_now() {
            return Ok(());
        }
        self.authenticator.authenticate().await?;
        let now = (self.clock)();
        self.state().since = Some(now);
        Ok(())
    }

    /// Turns the lock on or off. Turning it off always asks, whatever was asked before.
    pub async fn set(&self, enabled: bool) -> Result<(), BridgeError> {
        let _prompt = self.prompt.lock().await;
        if !enabled && self.enabled() {
            self.authenticator.authenticate().await?;
        }
        let text = if enabled { "on" } else { "off" };
        fs::write(&self.path, text).map_err(|error| {
            BridgeError::new(
                ErrorKind::Storage,
                format!("the app lock setting could not be saved: {error}"),
            )
        })?;
        let mut state = self.state();
        state.enabled = enabled;
        state.since = None;
        Ok(())
    }
}

/// What a code of the biometric plugin means. Only a missing screen lock or biometric is told
/// apart; every other code, and none, is a refusal.
#[cfg(any(test, not(feature = "e2e")))]
fn classify(code: Option<&str>) -> AuthError {
    match code {
        Some("noDeviceCredential" | "biometryNotEnrolled" | "passcodeNotSet") => {
            AuthError::NotSetUp
        }
        _ => AuthError::Refused,
    }
}

/// The phone's own prompt, which falls back to its PIN, pattern or password.
#[cfg(all(mobile, not(feature = "e2e")))]
pub struct Device(pub tauri::AppHandle<tauri::Wry>);

#[cfg(all(mobile, not(feature = "e2e")))]
impl Authenticator for Device {
    fn authenticate(&self) -> BoxFuture<'_, Result<(), AuthError>> {
        use tauri::plugin::mobile::PluginInvokeError;
        use tauri_plugin_biometric::{AuthOptions, BiometricExt, Error};

        let app = self.0.clone();
        Box::pin(async move {
            // The call blocks until the prompt closes.
            tauri::async_runtime::spawn_blocking(move || {
                let options = AuthOptions {
                    allow_device_credential: true,
                    title: Some("Unlock Imperium".into()),
                    ..AuthOptions::default()
                };
                app.biometric()
                    .authenticate("Confirm it is you".into(), options)
                    .map_err(|error| match error {
                        Error::PluginInvoke(PluginInvokeError::InvokeRejected(response)) => {
                            classify(response.code.as_deref())
                        }
                        _ => AuthError::Refused,
                    })
            })
            .await
            .unwrap_or(Err(AuthError::Refused))
        })
    }
}

/// The desktop build only serves checks and tests: it has nothing to ask, so it sends nothing.
#[cfg(all(desktop, not(feature = "e2e")))]
pub struct Device;

#[cfg(all(desktop, not(feature = "e2e")))]
impl Authenticator for Device {
    fn authenticate(&self) -> BoxFuture<'_, Result<(), AuthError>> {
        Box::pin(async { Err(classify(Some("passcodeNotSet"))) })
    }
}

/// The Android end-to-end job runs on an emulator with no screen lock and no user. Like the rest
/// of the `e2e` feature, it does not compile outside a debug build (`e2e.rs`).
#[cfg(feature = "e2e")]
pub struct AlwaysYes;

#[cfg(feature = "e2e")]
impl Authenticator for AlwaysYes {
    fn authenticate(&self) -> BoxFuture<'_, Result<(), AuthError>> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// Gives scripted answers, then refuses; counts what it was asked.
    #[derive(Default)]
    struct Fake {
        answers: Mutex<VecDeque<Result<(), AuthError>>>,
        asked: Mutex<usize>,
    }

    impl Authenticator for Fake {
        fn authenticate(&self) -> BoxFuture<'_, Result<(), AuthError>> {
            *self.asked.lock().unwrap() += 1;
            let answer = self.answers.lock().unwrap().pop_front();
            Box::pin(async move { answer.unwrap_or(Err(AuthError::Refused)) })
        }
    }

    fn fake(answers: &[Result<(), AuthError>]) -> Arc<Fake> {
        Arc::new(Fake {
            answers: Mutex::new(answers.iter().copied().collect()),
            asked: Mutex::new(0),
        })
    }

    type Times = Arc<Mutex<(Instant, SystemTime)>>;

    fn clocked(dir: &Path, fake: &Arc<Fake>) -> (AppLock, Times) {
        let times = Arc::new(Mutex::new((
            Instant::now(),
            SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000),
        )));
        let read = Arc::clone(&times);
        let lock = AppLock::with_clock(dir, fake.clone(), Box::new(move || *read.lock().unwrap()));
        (lock, times)
    }

    async fn respond(lock: &AppLock) -> Result<(), BridgeError> {
        lock.check("approvals.respond").await
    }

    #[tokio::test]
    async fn every_driving_call_waits_for_the_lock() {
        for method in [
            "session.send",
            "session.answer",
            "session.control",
            "session.create",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let fake = fake(&[Err(AuthError::Refused), Ok(())]);
            let (lock, _times) = clocked(dir.path(), &fake);
            assert!(lock.check(method).await.is_err(), "{method}");
            assert!(lock.check(method).await.is_ok(), "{method}");
        }
    }

    #[tokio::test]
    async fn lock_grace_ends_after_five_minutes_a_backward_clock_or_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(&[Ok(()), Ok(()), Ok(()), Ok(()), Ok(())]);
        let (lock, times) = clocked(dir.path(), &fake);
        let asked = || *fake.asked.lock().unwrap();

        respond(&lock).await.unwrap();
        times.lock().unwrap().0 += Duration::from_secs(299);
        times.lock().unwrap().1 += Duration::from_secs(299);
        respond(&lock).await.unwrap();
        assert_eq!(asked(), 1);

        // The wall clock moved on (the phone slept), the monotonic one did not.
        times.lock().unwrap().1 += Duration::from_secs(2);
        respond(&lock).await.unwrap();
        assert_eq!(asked(), 2);

        times.lock().unwrap().0 += Duration::from_secs(301);
        respond(&lock).await.unwrap();
        assert_eq!(asked(), 3);

        times.lock().unwrap().1 -= Duration::from_secs(1);
        respond(&lock).await.unwrap();
        assert_eq!(asked(), 4);

        let (restarted, _) = clocked(dir.path(), &fake);
        respond(&restarted).await.unwrap();
        assert_eq!(asked(), 5);
    }

    #[tokio::test]
    async fn turning_the_lock_off_needs_authentication() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(&[Ok(()), Err(AuthError::Refused), Ok(())]);
        let (lock, _) = clocked(dir.path(), &fake);
        respond(&lock).await.unwrap();

        // A recent success does not count for turning it off.
        let refused = lock.set(false).await.unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Locked);
        assert!(lock.enabled());
        assert!(clocked(dir.path(), &fake).0.enabled());

        lock.set(false).await.unwrap();
        assert!(!lock.enabled());
        assert!(!clocked(dir.path(), &fake).0.enabled());
        respond(&lock).await.unwrap();

        // Turning it on asks nothing, and the next call asks again.
        lock.set(true).await.unwrap();
        assert_eq!(*fake.asked.lock().unwrap(), 3);
        respond(&lock).await.unwrap_err();
    }

    #[test]
    fn the_lock_is_on_unless_its_file_says_off() {
        let dir = tempfile::tempdir().unwrap();
        for (text, enabled) in [("off\n", false), ("on", true), ("", true), ("OFF?", true)] {
            fs::write(dir.path().join(FILE), text).unwrap();
            assert_eq!(clocked(dir.path(), &fake(&[])).0.enabled(), enabled);
        }
    }

    #[test]
    fn a_missing_screen_lock_is_told_apart_from_a_refusal() {
        for code in [
            "noDeviceCredential",
            "biometryNotEnrolled",
            "passcodeNotSet",
        ] {
            assert_eq!(classify(Some(code)), AuthError::NotSetUp);
        }
        for code in [Some("userCancel"), Some("authenticationFailed"), None] {
            assert_eq!(classify(code), AuthError::Refused);
        }
        let message = BridgeError::from(AuthError::NotSetUp).message;
        assert!(message.starts_with("set up a screen lock"), "{message}");
    }

    #[tokio::test]
    async fn the_lock_asks_only_for_calls_that_act() {
        let dir = tempfile::tempdir().unwrap();
        let fake = fake(&[]);
        let (lock, _) = clocked(dir.path(), &fake);
        lock.check("session.list").await.unwrap();
        lock.check("approvals.list").await.unwrap();
        for method in GATED {
            lock.check(method).await.unwrap_err();
        }
        assert_eq!(*fake.asked.lock().unwrap(), GATED.len());
    }
}
