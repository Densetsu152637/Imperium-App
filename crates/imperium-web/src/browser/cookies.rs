//! Which cookies a session's browser sees: the profile it starts in, the user's per-session
//! opt-out, turns nobody typed, and what the Browser panel is told about sign-ins.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};

use reqwest::header::HeaderValue;
use serde_json::{Value, json};
use url::Url;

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

#[derive(Debug, Default)]
pub(super) struct CookieState {
    opted_out: AtomicBool,
    signed_in: AtomicBool,
    /// The profile the current browser was started in.
    opened: Mutex<Option<ProfileMode>>,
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
        self.policy
            .as_ref()
            .map_or(self.mode, |policy| policy.mode())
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
