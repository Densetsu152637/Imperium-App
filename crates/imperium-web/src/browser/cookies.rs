//! Which cookies a session's browser sees: the profile it starts in, the user's per-session
//! opt-out, turns nobody typed, what the Browser panel is told about sign-ins, and the user's
//! confirmed import of one site's cookies from another browser ([`super::import`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use url::Url;

use super::import::{self, Importer, Profile, Site};
use super::service::ProfileMode;
use super::session::Browser;
use super::tools::BrowserSetup;

/// What the daemon decides about a session's browser, asked at each browser start and call.
pub trait BrowserPolicy: Send + Sync + std::fmt::Debug {
    /// The profile the session's next browser starts in.
    fn mode(&self) -> ProfileMode;
    /// The turn running now answers no one's typed message: signed-in profiles are out of reach.
    fn unattended_turn(&self) -> bool;
}

/// What the browser tools answer in such a turn.
pub const SIGNED_IN_REFUSED: &str = "the browser's saved sign-ins are not available in a turn \
    nobody typed (a scheduled, background or report turn), so browser tools are refused; carry \
    on without the browser";

/// How long what the user was shown can still be confirmed.
const PREVIEW_LIFETIME: Duration = Duration::from_secs(120);

#[derive(Debug, Default)]
pub(super) struct CookieState {
    opted_out: AtomicBool,
    signed_in: AtomicBool,
    /// The user moved this session to a profile of its own for an import. Kept while the
    /// daemon runs.
    own_profile: AtomicBool,
    /// The profile the current browser was started in.
    opened: Mutex<Option<ProfileMode>>,
    /// The one import offer of this session: a new preview replaces it, an import takes it.
    offer: Mutex<Option<Offer>>,
    /// Stands for the user's home folder in tests.
    home: Mutex<Option<PathBuf>>,
}

#[derive(Debug)]
struct Offer {
    preview: ImportPreview,
    made: Instant,
}

/// What an import would do, as the user is shown it: the only thing an import can then name.
/// Counts and names only, never a cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPreview {
    pub id: String,
    /// The site's host, as [`Site`] reads what the user typed.
    pub site: String,
    /// The source profile's [`Profile::id`].
    pub source: String,
    /// Cookies that can be tried.
    pub count: usize,
    /// Cookies left out, by reason.
    pub skipped: BTreeMap<&'static str, usize>,
    /// The profile they would go to.
    pub target: ProfileMode,
}

/// What an import did. Counts and the site only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub site: String,
    pub imported: usize,
    pub skipped: BTreeMap<&'static str, usize>,
    pub target: ProfileMode,
}

const OFF_REFUSED: &str = "this session's browser keeps no saved sign-ins (cookies are off for \
    it), so nothing can be imported";
const PREVIEW_REFUSED: &str = "the import was not previewed for this session, or the preview \
    was used or is too old: look at the site again";
const CHANGED_REFUSED: &str = "the site, source profile, count or target is not what was \
    previewed: look at the site again";

fn reasons(skipped: &import::Skipped) -> BTreeMap<&'static str, usize> {
    skipped
        .iter()
        .map(|(reason, count)| (reason.as_str(), *count))
        .collect()
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn preview_id() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "the system gave no random bytes".to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Runs a blocking read of another browser's store.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| "reading the other browser stopped".to_string())?
}

fn profile_of(profiles: Vec<Profile>, source: &str) -> Result<Profile, String> {
    profiles
        .into_iter()
        .find(|profile| profile.id() == source)
        .ok_or_else(|| "there is no such browser profile".to_string())
}

/// What the Browser panel shows about a session's cookies. Domain names only, never values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieBadge {
    pub shared_cookies: bool,
    pub signed_in: bool,
    pub cookie_sites: Vec<String>,
}

impl CookieState {
    fn opened(&self) -> Option<ProfileMode> {
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A browser was started in `mode`: a new context, so nothing is signed in yet.
    pub(super) fn started(&self, mode: ProfileMode) {
        *self.opened.lock().unwrap_or_else(PoisonError::into_inner) = Some(mode);
        self.signed_in.store(false, Ordering::SeqCst);
    }
}

impl BrowserSetup {
    /// Lets the daemon decide the profile and refuse unattended turns.
    pub fn with_policy(mut self, policy: std::sync::Arc<dyn BrowserPolicy>) -> Self {
        self.policy = Some(policy);
        self
    }

    /// The profile the next browser starts in. An opt-out always wins.
    pub fn next_mode(&self) -> ProfileMode {
        if self.opted_out() {
            return ProfileMode::Off;
        }
        let mode = self
            .policy
            .as_ref()
            .map_or(self.mode, |policy| policy.mode());
        // A profile of its own never turns cookies on for a session that has them off.
        if mode != ProfileMode::Off && self.cookies.own_profile.load(Ordering::SeqCst) {
            return ProfileMode::PerSession;
        }
        mode
    }

    pub fn opted_out(&self) -> bool {
        self.cookies.opted_out.load(Ordering::SeqCst)
    }

    /// Sets the opt-out recorded for a resumed session, before any browser starts.
    pub fn set_opted_out(&self) {
        self.cookies.opted_out.store(true, Ordering::SeqCst);
    }

    /// The user takes this session off the saved cookies, for good: an open tab in a saved
    /// profile is closed, and the next call starts an `off` context.
    pub async fn opt_out(&self) {
        self.set_opted_out();
        let mut guard = self.instance.lock().await;
        if self.cookies.opened() != Some(ProfileMode::Off)
            && let Some(mut browser) = guard.take()
        {
            browser.close_now();
        }
    }

    /// Why a browser tool is refused now, if it is.
    pub(super) async fn unattended_refusal(&self) -> Option<&'static str> {
        if !self.policy.as_ref()?.unattended_turn() {
            return None;
        }
        let open = self.instance.lock().await.is_some();
        // A sign-in made in this browser (the user took over, or imported cookies) is as much
        // theirs as a saved profile, whatever the mode.
        if open && self.cookies.signed_in.load(Ordering::SeqCst) {
            return Some(SIGNED_IN_REFUSED);
        }
        let mode = match self.cookies.opened() {
            Some(mode) if open => mode,
            _ => self.next_mode(),
        };
        (mode != ProfileMode::Off).then_some(SIGNED_IN_REFUSED)
    }

    /// The session's context holds the user's sign-ins (a takeover, or a cookie import).
    pub fn mark_signed_in(&self) {
        self.cookies.signed_in.store(true, Ordering::SeqCst);
    }

    /// Why `browser_eval` is refused now: it is for a context of its own with no sign-ins.
    pub(super) fn eval_refusal(&self) -> Option<&'static str> {
        if !self.diagnostics {
            return Some("browser diagnostics are off for this session");
        }
        if self.cookies.opened().unwrap_or_else(|| self.next_mode()) != ProfileMode::Off {
            return Some("browser_eval is refused: this browser keeps saved sign-ins");
        }
        self.cookies.signed_in.load(Ordering::SeqCst).then_some(
            "browser_eval is refused: the user signed in or imported cookies in this browser",
        )
    }

    /// Closes the session's context and, for a profile of its own, deletes it. The shared
    /// profile is not one session's to clear: that is `BrowserService::clear_shared`.
    pub async fn clear_own_data(&self) -> Result<(), String> {
        if self.next_mode() == ProfileMode::Shared {
            return Err(
                "this session uses the shared profile; clear the shared data instead".into(),
            );
        }
        if let Some(mut browser) = self.instance.lock().await.take() {
            browser.close_now();
        }
        self.service.end_session(&self.session_id, true).await;
        Ok(())
    }

    /// The other browsers' profiles an import can read from. Reads files: call it off the
    /// async runtime.
    pub fn import_sources(&self) -> Vec<Profile> {
        match locked(&self.cookies.home).clone() {
            Some(home) => import::list_profiles_in(import::System::current(), &home),
            None => import::list_profiles(),
        }
    }

    /// Counts what an import of `site` from `source` would bring, and remembers it as the one
    /// thing the user can confirm. No value is read and no browser started. `copies` is the
    /// browser data folder.
    pub async fn preview_import(
        &self,
        copies: &Path,
        site: &str,
        source: &str,
    ) -> Result<ImportPreview, String> {
        // Whatever was offered before is withdrawn, also when this preview fails.
        *locked(&self.cookies.offer) = None;
        let target = self.next_mode();
        if target == ProfileMode::Off {
            return Err(OFF_REFUSED.into());
        }
        let site = Site::parse(site).map_err(|error| error.to_string())?;
        let importer = Importer::new(copies);
        let (counted, site) = (site.clone(), site.host().to_string());
        let (this, wanted) = (self.clone(), source.to_string());
        let counts = blocking(move || {
            let profile = profile_of(this.import_sources(), &wanted)?;
            importer
                .count(&counted, &profile)
                .map_err(|error| error.to_string())
        })
        .await?;
        let preview = ImportPreview {
            id: preview_id()?,
            site,
            source: source.to_string(),
            count: counts.readable,
            skipped: reasons(&counts.skipped),
            target,
        };
        *locked(&self.cookies.offer) = Some(Offer {
            preview: preview.clone(),
            made: Instant::now(),
        });
        Ok(preview)
    }

    /// The offer `id` names, taken: one preview confirms one import.
    fn take_offer(
        &self,
        id: &str,
        site: &str,
        source: &str,
        count: usize,
    ) -> Result<ImportPreview, String> {
        let mut offer = locked(&self.cookies.offer);
        if offer.as_ref().is_none_or(|offer| offer.preview.id != id) {
            return Err(PREVIEW_REFUSED.into());
        }
        let Some(offer) = offer.take() else {
            return Err(PREVIEW_REFUSED.into());
        };
        if offer.made.elapsed() > PREVIEW_LIFETIME {
            return Err(PREVIEW_REFUSED.into());
        }
        let preview = offer.preview;
        if preview.site != site || preview.source != source || preview.count != count {
            return Err(CHANGED_REFUSED.into());
        }
        Ok(preview)
    }

    /// Imports what the user confirmed: reads the site's cookies from the source, sets them in
    /// this session's browser and marks its context as signed in. `id`, `site`, `source` and
    /// `count` are the preview's; `own_profile` sends them to a profile of this session's own
    /// instead of the preview's target.
    pub async fn import_cookies(
        &self,
        copies: &Path,
        id: &str,
        site: &str,
        source: &str,
        count: usize,
        own_profile: bool,
    ) -> Result<Imported, String> {
        let preview = self.take_offer(id, site, source, count)?;
        if self.next_mode() == ProfileMode::Off {
            return Err(OFF_REFUSED.into());
        }
        if !own_profile && self.next_mode() != preview.target {
            return Err(CHANGED_REFUSED.into());
        }
        let site = Site::parse(&preview.site).map_err(|error| error.to_string())?;
        let importer = Importer::new(copies);
        let (this, wanted) = (self.clone(), preview.source.clone());
        let read = blocking(move || {
            let profile = profile_of(this.import_sources(), &wanted)?;
            importer
                .read(&site, &profile)
                .map_err(|error| error.to_string())
        })
        .await?;
        if read.cookies.len() > preview.count {
            return Err(CHANGED_REFUSED.into());
        }
        if read.cookies.is_empty() {
            return Err("none of the site's cookies could be read".into());
        }
        // The values leave this process only towards the browser's own pipe.
        let params: Vec<Value> = read.cookies.iter().map(import::Cookie::param).collect();
        let imported = params.len();

        let mut guard = self.instance.lock().await;
        // Looked at again under the lock an opt-out takes: reading can take long (a system key
        // prompt), and the setting is read live.
        let mode = self.next_mode();
        if mode == ProfileMode::Off {
            return Err(OFF_REFUSED.into());
        }
        if !own_profile && mode != preview.target {
            return Err(CHANGED_REFUSED.into());
        }
        let had_own = own_profile && self.cookies.own_profile.swap(true, Ordering::SeqCst);
        let target = if own_profile {
            ProfileMode::PerSession
        } else {
            mode
        };
        // A browser already open in another profile is closed, so the next one is the target's.
        if self.cookies.opened().is_some_and(|mode| mode != target)
            && let Some(mut browser) = guard.take()
        {
            browser.close_now();
        }
        let set = match self.running_in(&mut guard, target).await {
            Ok(browser) => browser.set_cookies(params).await,
            Err(error) => Err(error),
        };
        if let Err(error) = set {
            if own_profile && !had_own {
                self.cookies.own_profile.store(false, Ordering::SeqCst);
            }
            return Err(error);
        }
        self.mark_signed_in();
        Ok(Imported {
            site: preview.site,
            imported,
            skipped: reasons(&read.skipped),
            target,
        })
    }

    /// The running browser, started in `mode` first if there is none. The site judge is
    /// installed by the next tool call, as for any browser not yet guarded.
    async fn running_in<'a>(
        &self,
        guard: &'a mut Option<Browser>,
        mode: ProfileMode,
    ) -> Result<&'a mut Browser, String> {
        if guard.as_ref().is_some_and(Browser::refusal_lost) {
            *guard = None;
        }
        if guard.is_none() {
            *guard = Some(self.service.open(mode, &self.session_id).await?);
            self.cookies.started(mode);
        }
        let browser = guard.as_mut().ok_or("the browser is not running")?;
        browser.touch();
        Ok(browser)
    }

    /// The badge for the running browser.
    pub async fn cookie_badge(&self) -> CookieBadge {
        let mut guard = self.instance.lock().await;
        let Some(browser) = guard.as_mut() else {
            return CookieBadge::default();
        };
        CookieBadge {
            shared_cookies: self.cookies.opened() == Some(ProfileMode::Shared),
            signed_in: self.cookies.signed_in.load(Ordering::SeqCst),
            cookie_sites: browser.cookie_sites().await.unwrap_or_default(),
        }
    }
}

/// The sites in a `Storage.getCookies` answer; nothing but the domain names is kept.
fn cookie_domains(answer: &Value) -> Vec<String> {
    answer["cookies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|cookie| cookie["domain"].as_str())
        .map(|domain| domain.trim_start_matches('.').to_string())
        .filter(|domain| !domain.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// The cookies this browser would send to one approved URL, attached to a download's requests
/// to that URL's origin only. The values are secrets: no `Debug`, never in a result or a log.
pub(super) struct SiteCookies {
    origin: url::Origin,
    header: HeaderValue,
    values: Vec<String>,
}

/// Values shorter than this are too short to be a sign-in secret, and replacing them would
/// mangle ordinary text.
const SCRUB_FROM: usize = 8;

impl SiteCookies {
    fn from_answer(url: &Url, answer: &Value) -> Option<Self> {
        let mut pairs = Vec::new();
        let mut values = Vec::new();
        for cookie in answer["cookies"].as_array().into_iter().flatten() {
            let name = cookie["name"].as_str().unwrap_or_default();
            let value = cookie["value"].as_str().unwrap_or_default();
            let pair = if name.is_empty() {
                value.to_string()
            } else {
                format!("{name}={value}")
            };
            // One cookie that cannot go in a header is left out, not the whole request.
            if pair.is_empty() || HeaderValue::from_str(&pair).is_err() {
                continue;
            }
            if value.len() >= SCRUB_FROM {
                values.push(value.to_string());
            }
            pairs.push(pair);
        }
        if pairs.is_empty() {
            return None;
        }
        let mut header = HeaderValue::from_str(&pairs.join("; ")).ok()?;
        header.set_sensitive(true);
        Some(Self {
            origin: url.origin(),
            header,
            values,
        })
    }

    /// The header for a request to `url`: only where scheme, host and port are the approved
    /// URL's.
    pub(super) fn for_url(&self, url: &Url) -> Option<HeaderValue> {
        (url.origin() == self.origin).then(|| self.header.clone())
    }

    /// `text` with any cookie value a server echoed back (a file name, a redirect) removed.
    pub(super) fn scrub(&self, text: String) -> String {
        self.values
            .iter()
            .fold(text, |text, value| text.replace(value.as_str(), "[cookie]"))
    }
}

impl Browser {
    /// What the browser would send to `url` (its own `Secure`, path and domain rules), from
    /// this session's context only: the call goes to the session's page.
    pub(super) async fn site_cookies(&mut self, url: &str) -> Option<SiteCookies> {
        let parsed = Url::parse(url).ok()?;
        match self
            .call("Network.getCookies", json!({ "urls": [url] }))
            .await
        {
            Ok(answer) => SiteCookies::from_answer(&parsed, &answer),
            Err(_) => {
                tracing::debug!("the browser gave no cookies; downloading without them");
                None
            }
        }
    }

    /// Sets `cookies` (`Storage.setCookies` parameters) in this session's context. The browser's
    /// own answer is not passed on: it may quote what it was sent.
    async fn set_cookies(&mut self, cookies: Vec<Value>) -> Result<(), String> {
        let params = match self.isolated_context() {
            Some(context) => json!({ "cookies": cookies, "browserContextId": context }),
            None => json!({ "cookies": cookies }),
        };
        self.browser_call("Storage.setCookies", params)
            .await
            .map(|_| ())
            .map_err(|_| "the browser did not take the cookies".to_string())
    }

    /// The domains that have a cookie in this browser's context.
    async fn cookie_sites(&mut self) -> Result<Vec<String>, String> {
        let params = match self.isolated_context() {
            Some(context) => json!({ "browserContextId": context }),
            None => json!({}),
        };
        let answer = self.browser_call("Storage.getCookies", params).await?;
        Ok(cookie_domains(&answer))
    }
}

/// What tests reach into.
impl BrowserSetup {
    /// Lists the browser profiles of `home` in place of the user's own.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_import_home_for_tests(&self, home: &Path) {
        *locked(&self.cookies.home) = Some(home.to_path_buf());
    }

    /// Makes the standing offer `by` older.
    #[cfg(any(test, feature = "test-support"))]
    pub fn age_import_offer_for_tests(&self, by: Duration) {
        if let Some(offer) = locked(&self.cookies.offer).as_mut()
            && let Some(made) = offer.made.checked_sub(by)
        {
            offer.made = made;
        }
    }

    /// Whether the context is marked as holding the user's sign-ins.
    #[cfg(test)]
    pub(super) fn is_signed_in(&self) -> bool {
        self.cookies.signed_in.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::browser::service::{BrowserConfig, BrowserService};

    #[derive(Debug, Default)]
    struct Fixed {
        unattended: AtomicBool,
    }

    impl BrowserPolicy for Fixed {
        fn mode(&self) -> ProfileMode {
            ProfileMode::Shared
        }
        fn unattended_turn(&self) -> bool {
            self.unattended.load(Ordering::SeqCst)
        }
    }

    fn setup(policy: Arc<Fixed>) -> BrowserSetup {
        let root = std::env::temp_dir().join("imperium-cookie-policy-test");
        let service = BrowserService::new(BrowserConfig::new("no-browser".into(), root, true));
        service
            .session("s1", ProfileMode::Shared)
            .with_policy(policy)
    }

    #[tokio::test]
    async fn an_opt_out_wins_over_the_setting() {
        let setup = setup(Arc::default());
        assert_eq!(setup.next_mode(), ProfileMode::Shared);
        setup.opt_out().await;
        assert_eq!(setup.next_mode(), ProfileMode::Off);
        // A clone (the tools' own handle) sees it too.
        assert_eq!(setup.clone().next_mode(), ProfileMode::Off);
    }

    #[tokio::test]
    async fn an_unattended_turn_is_refused_until_a_typed_one() {
        let policy = Arc::new(Fixed::default());
        let setup = setup(Arc::clone(&policy));
        assert_eq!(setup.unattended_refusal().await, None);
        policy.unattended.store(true, Ordering::SeqCst);
        assert_eq!(setup.unattended_refusal().await, Some(SIGNED_IN_REFUSED));
        policy.unattended.store(false, Ordering::SeqCst);
        assert_eq!(setup.unattended_refusal().await, None);
        // An opted-out session's context has nothing to protect.
        setup.opt_out().await;
        policy.unattended.store(true, Ordering::SeqCst);
        assert_eq!(setup.unattended_refusal().await, None);
    }

    #[test]
    fn only_domain_names_leave_the_cookie_list() {
        let answer = json!({"cookies": [
            {"domain": ".example.com", "name": "sid", "value": "SECRET"},
            {"domain": "example.com", "name": "b", "value": "SECRET"},
        ]});
        assert_eq!(cookie_domains(&answer), ["example.com"]);
        assert!(!format!("{:?}", cookie_domains(&answer)).contains("SECRET"));
    }

    #[test]
    fn cookies_go_to_the_approved_origin_only_and_echoes_are_removed() {
        let url = Url::parse("https://a.example/f").unwrap();
        let answer = json!({"cookies": [
            {"name": "sid", "value": "s3cret-value"},
            {"name": "bad", "value": "line\nbreak"}
        ]});
        let cookies = SiteCookies::from_answer(&url, &answer).unwrap();
        let header = cookies.for_url(&url).unwrap();
        assert_eq!(header.to_str().unwrap(), "sid=s3cret-value");
        assert!(header.is_sensitive());
        for other in [
            "http://a.example/f",
            "https://b.example/f",
            "https://a.example:444/f",
        ] {
            assert!(
                cookies.for_url(&Url::parse(other).unwrap()).is_none(),
                "{other}"
            );
        }
        assert_eq!(
            cookies.scrub("saved s3cret-value.txt".into()),
            "saved [cookie].txt"
        );
        assert!(SiteCookies::from_answer(&url, &json!({"cookies": []})).is_none());
    }
}
