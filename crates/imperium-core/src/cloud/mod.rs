//! Imperium Cloud on this computer: sign-in and sign-out, where the device key is kept, the
//! account's status, usage and security notices, the local caps' record, and the portal's
//! account dashboard at `/portal`.
//!
//! - **Sign-in** ([`sign_in`]) is the OAuth authorization-code flow with PKCE `S256` and an RFC
//!   8252 loopback redirect (the authorization page opens in the **system browser**, never the
//!   app's Browser panel, which an agent can drive), or the RFC 8628 device flow for headless
//!   machines. Either ends with the minted key held in memory until the user confirms the
//!   account it belongs to; declining (or closing the connection) revokes it at once and stores
//!   nothing.
//! - **Storage.** The key goes only to the keychain, through [`CloudSecrets`]; `config.toml`
//!   gets only `[endpoints.imperium]` with `api_key = { secret = "imperium.cloud" }`. The
//!   account's email and provider, the notices seen and the local caps live in `<data>/cloud/`,
//!   which the safety floor guards (a write or a command naming it asks every time, and the
//!   question is the user's alone).
//! - **Sign-out** revokes at the gateway first, then deletes the secret and the endpoint entry.
//!   Offline, the key is deleted from `imperium.cloud` and kept only under
//!   `imperium.cloud.revoke_pending` until a retried revocation goes through: the one call the
//!   daemon makes with no `imperium` endpoint (goal G1's exception), and only to the revoke route.
//! - **Notices.** While signed in the daemon reads `GET /v1/account/notices` at start and every
//!   five minutes and announces each new one as `cloud.notice`.
//!
//! Who may call each `cloud.*` method is decided in `rpc/cloud.rs`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use imperium_api::cloud_host;
use imperium_api::sync::lock;
use imperium_cloud_client::account::{NoticeList, UsageGroupBy, UsageReport};
use imperium_cloud_client::key::{ApiKey, redact};
use imperium_cloud_client::oauth::{AccountInfo, IdentityProvider};
use imperium_cloud_client::routes;
use imperium_config::{CloudSecret, CloudSecrets, IMPERIUM_ENDPOINT};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    CLOUD_NOTICE, CloudAccount, CloudLimits, CloudNotice, CloudOpenTopUpParams,
    CloudOpenTopUpResult, CloudPortalPage, CloudSignInFlow, CloudSignInPollParams,
    CloudSignInPollResult, CloudSignInStartParams, CloudSignInStarted, CloudSignInState,
    CloudSignOutResult, CloudStatusResult, CloudUsageParams, CloudUsageResult, CloudUsageRow,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;

use crate::DaemonState;

pub(crate) mod account;
pub(crate) mod caps;
mod catalogue;
mod log;
mod money;
mod sign_in;

pub(crate) use catalogue::{add_model, catalogue};
pub use log::Redacting;

/// How long a sign-in waits for the browser (or the device code) and then for the user to
/// confirm the account.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(600);
/// How long a `cloud.usage` answer is reused for the same question.
const USAGE_CACHE: Duration = Duration::from_secs(30);
/// How often the security notices are read while signed in.
const NOTICE_INTERVAL: Duration = Duration::from_secs(300);
/// The first wait before a queued revocation is tried again; it doubles up to the maximum.
const REVOKE_RETRY_FIRST: Duration = Duration::from_secs(30);
const REVOKE_RETRY_MAX: Duration = Duration::from_secs(900);
/// The web portal (a reserved name that resolves nowhere).
pub(crate) const PORTAL_URL: &str = "https://account.imperium-cloud.invalid";
/// What a caller is told when it is not signed in.
const NOT_SIGNED_IN: &str = "this computer is not signed in to Imperium Cloud: run `imperium \
     cloud login`, or sign in in the desktop app under Settings, Imperium Cloud";

/// Opens a URL for the user. The daemon's is [`SystemBrowser`]; tests put a recorder in its
/// place.
pub trait OpenUrl: Send + Sync + std::fmt::Debug {
    /// Opens `url`; an error says why it could not.
    fn open(&self, url: &str) -> Result<(), String>;
}

/// The operating system's default browser: never the app's own Browser panel, which an agent
/// can drive.
#[derive(Debug, Default)]
pub struct SystemBrowser;

/// Whether `url` may go to the system opener: `https`, or `http` to exactly `127.0.0.1` with a
/// port, and in either case no user name or password (`http://127.0.0.1:x@evil.com/` is a
/// request to evil.com) and nothing a shell or an argument parser could take for more.
fn is_openable(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => parsed.host_str() == Some("127.0.0.1") && parsed.port().is_some(),
        _ => false,
    }
}

impl OpenUrl for SystemBrowser {
    fn open(&self, url: &str) -> Result<(), String> {
        // Only a web address goes to the operating system's opener, as one argument (no shell).
        if !is_openable(url) {
            return Err(format!("not a web address: {url}"));
        }
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("rundll32");
            command.args(["url.dll,FileProtocolHandler", url]);
            command
        } else if cfg!(target_os = "macos") {
            let mut command = std::process::Command::new("open");
            command.arg(url);
            command
        } else {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(url);
            command
        };
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        // The browser is the user's, and stays open when the daemon exits (see
        // `state::workspaces::open_with_system`).
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if command
                .creation_flags(CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW)
                .spawn()
                .is_ok()
            {
                return Ok(());
            }
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("could not open the browser: {error}"))
    }
}

/// Intervals a test may shorten.
#[derive(Debug, Clone, Copy)]
struct Timing {
    sign_in: Duration,
    notices: Duration,
    revoke_first: Duration,
    /// The shortest wait between two catalogue fetches, whoever asks.
    catalogue_gap: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            sign_in: SIGN_IN_TIMEOUT,
            notices: NOTICE_INTERVAL,
            revoke_first: REVOKE_RETRY_FIRST,
            catalogue_gap: catalogue::MIN_GAP,
        }
    }
}

/// The daemon's Imperium Cloud state.
#[derive(Debug)]
pub struct Cloud {
    /// The daemon's keychain handle for Imperium Cloud's own secrets, for what must be kept when
    /// the daemon stops (a key that still needs revoking).
    secrets: CloudSecrets,
    sign_ins: Mutex<HashMap<String, Arc<sign_in::SignIn>>>,
    opener: Mutex<Arc<dyn OpenUrl>>,
    notices: Mutex<Vec<CloudNotice>>,
    notice_task: Mutex<Option<JoinHandle<()>>>,
    revoke_task: Mutex<Option<JoinHandle<()>>>,
    timing: Mutex<Timing>,
    /// The last `cloud.usage` answer, reused for [`USAGE_CACHE`] so a client polling it does not
    /// become a stream of gateway calls.
    usage: Mutex<Option<(std::time::Instant, CloudUsageParams, CloudUsageResult)>>,
    /// Serialises what stores or deletes the key (a confirmed sign-in, a sign-out).
    keys: tokio::sync::Mutex<()>,
    /// Serialises the caps' spend ledger, so parallel calls cannot each see the same room.
    spend: Mutex<()>,
    /// Serialises catalogue fetches, so two callers opening the picker together make one request.
    /// Holds the last attempt (when it began and the error it ended in, if any), so a fetch that
    /// failed is not retried inside the gap either.
    catalogue: tokio::sync::Mutex<Option<catalogue::Attempt>>,
}

impl Cloud {
    /// The state of a daemon whose Imperium Cloud secrets are in `secrets`.
    pub(crate) fn new(secrets: CloudSecrets) -> Self {
        Cloud {
            secrets,
            sign_ins: Mutex::default(),
            opener: Mutex::new(Arc::new(SystemBrowser)),
            notices: Mutex::default(),
            notice_task: Mutex::default(),
            revoke_task: Mutex::default(),
            timing: Mutex::default(),
            usage: Mutex::default(),
            keys: tokio::sync::Mutex::new(()),
            spend: Mutex::default(),
            catalogue: tokio::sync::Mutex::new(None),
        }
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        for slot in [&self.notice_task, &self.revoke_task] {
            if let Some(task) = lock(slot).take() {
                task.abort();
            }
        }
        // A sign-in still waiting for its confirmation holds a minted key: it is queued for
        // revoking (kept under `imperium.cloud.revoke_pending`, retried at the next start)
        // rather than lost with the daemon.
        let mut unconfirmed = Vec::new();
        for sign_in in lock(&self.sign_ins).values() {
            if let Some(key) = sign_in.decline() {
                unconfirmed.push(key);
            }
            sign_in.stop();
        }
        if !unconfirmed.is_empty() {
            let mut pending = pending_revocations(&self.secrets);
            for key in unconfirmed {
                if !pending.contains(&key) {
                    pending.push(key);
                }
            }
            if let Err(error) = store_pending(&self.secrets, &pending) {
                tracing::error!(%error, "could not queue the revocation of an unconfirmed Imperium Cloud key");
            }
        }
    }
}

impl Cloud {
    /// Puts `opener` in the system browser's place. For tests: a release build has no such
    /// switch.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_opener_for_tests(&self, opener: Arc<dyn OpenUrl>) {
        *lock(&self.opener) = opener;
    }

    /// Shortens the sign-in timeout, the notice interval and the first revocation retry. For
    /// tests.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_timing_for_tests(&self, sign_in: Duration, notices: Duration, revoke: Duration) {
        let mut timing = lock(&self.timing);
        *timing = Timing {
            sign_in,
            notices,
            revoke_first: revoke,
            ..*timing
        };
    }

    /// Sets the shortest wait between two catalogue fetches. For tests.
    #[cfg(any(test, feature = "testing"))]
    pub fn set_catalogue_gap_for_tests(&self, gap: Duration) {
        lock(&self.timing).catalogue_gap = gap;
    }

    fn timing(&self) -> Timing {
        *lock(&self.timing)
    }

    fn opener(&self) -> Arc<dyn OpenUrl> {
        Arc::clone(&lock(&self.opener))
    }
}

/// `<data>/cloud/`.
pub(crate) fn cloud_dir(paths: &imperium_config::Paths) -> PathBuf {
    paths.data_dir().join("cloud")
}

fn secrets(state: &DaemonState) -> CloudSecrets {
    CloudSecrets::new(Arc::clone(state.secrets()))
}

/// The gateway's origin (no `/v1`): the `imperium` endpoint's `base_url` when set, else the
/// built-in host, and only when the key may be sent there.
fn gateway(state: &DaemonState) -> Result<String, String> {
    let url = state
        .settings()
        .endpoints
        .get(IMPERIUM_ENDPOINT)
        .map(|endpoint| endpoint.base_url.clone())
        .filter(|url| !url.trim().is_empty())
        .unwrap_or_else(cloud_host::default_base_url);
    cloud_host::check(&url).map_err(|refusal| refusal.message().to_string())?;
    Ok(imperium_cloud_client::origin(&url))
}

/// Whether `origin` names a host that can exist: `.invalid` is reserved and resolves nowhere, which
/// is what the built-in host is while Imperium Cloud has no public address.
fn is_public(origin: &str) -> bool {
    let rest = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    let host = rest.split(['/', ':']).next().unwrap_or_default();
    !host.trim_end_matches('.').ends_with(".invalid")
}

/// The HTTP client for the gateway: certificate verification on (the default), no redirects
/// followed (a redirect could carry a request elsewhere), bounded waits.
fn http() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("could not set up the HTTP client: {error}"))
}

/// `application/x-www-form-urlencoded` text of `pairs`.
fn form(pairs: &[(&str, String)]) -> String {
    use imperium_cloud_client::oauth::percent_encode;
    pairs
        .iter()
        .map(|(name, value)| format!("{}={}", percent_encode(name), percent_encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Posts a form; the status and body, or why nothing came back. Errors never hold the body.
async fn post_form(url: &str, pairs: &[(&str, String)]) -> Result<(u16, String), String> {
    let response = http()?
        .post(url)
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(form(pairs))
        .send()
        .await
        .map_err(|error| format!("could not reach Imperium Cloud: {}", without_url(&error)))?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    Ok((status, body))
}

/// A request with the device key; the status and body.
async fn with_key(request: reqwest::RequestBuilder, key: &ApiKey) -> Result<(u16, String), String> {
    let response = request
        .bearer_auth(key.expose_secret())
        .header("accept", "application/json")
        .send()
        .await
        .map_err(|error| format!("could not reach Imperium Cloud: {}", without_url(&error)))?;
    let status = response.status().as_u16();
    let body = response.text().await.unwrap_or_default();
    Ok((status, body))
}

/// A transport error's text without the URL (a query could hold a code).
fn without_url(error: &reqwest::Error) -> String {
    let error = error.to_string();
    match error.split_once(" for url (") {
        Some((head, _)) => head.to_string(),
        None => redact(&error).into_owned(),
    }
}

/// The device's name, shown on the consent page (chosen by the device, so not proof of anything).
fn device_name() -> String {
    sysinfo::System::host_name()
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "this computer".to_string())
}

fn provider_name(provider: IdentityProvider) -> String {
    match provider {
        IdentityProvider::Google => "google",
        IdentityProvider::Github => "github",
        IdentityProvider::Microsoft => "microsoft",
        IdentityProvider::Other => "other",
    }
    .to_string()
}

fn wire_account(account: &AccountInfo) -> CloudAccount {
    CloudAccount {
        email: account.email.clone(),
        provider: provider_name(account.provider),
    }
}

/// What `<data>/cloud/account.json` holds: who the key belongs to (never the key).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AccountRecord {
    email: String,
    provider: String,
    key_hint: String,
}

/// The security notices already announced.
#[derive(Debug, Default, Serialize, Deserialize)]
struct SeenNotices {
    seen: Vec<String>,
}

/// Most notice ids remembered.
const MAX_SEEN: usize = 500;

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Writes `value` to `path` through a temporary file beside it.
fn write_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text).map_err(|error| format!("{}: {error}", path.display()))?;
    std::fs::rename(&temporary, path).map_err(|error| format!("{}: {error}", path.display()))
}

fn account_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("account.json")
}

fn limits_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("limits.json")
}

fn notices_file(state: &DaemonState) -> PathBuf {
    cloud_dir(state.paths()).join("notices.json")
}

/// The stored device key, when there is one and it is well formed.
fn stored_key(state: &DaemonState) -> Option<ApiKey> {
    let text = secrets(state).load(CloudSecret::Key).ok().flatten()?;
    ApiKey::parse(&text).ok()
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, redact(&message.into()).into_owned())
}

fn internal(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INTERNAL_ERROR, redact(&message.into()).into_owned())
}

/// `cloud.status`.
/// The device key while this computer is signed in, for the daemon's own link to Imperium
/// Cloud's relay. Never logged or sent anywhere else.
pub(crate) fn device_key(state: &DaemonState) -> Option<String> {
    state.cloud().secrets.load(CloudSecret::Key).ok().flatten()
}

pub(crate) fn status(state: &DaemonState) -> CloudStatusResult {
    let key = stored_key(state);
    // The record belongs to the key it was written for: under any other key the account is
    // unknown, never the earlier one.
    let account: Option<AccountRecord> = key.as_ref().and_then(|key| {
        read_json(&account_file(state))
            .filter(|record: &AccountRecord| record.key_hint == key.to_string())
    });
    CloudStatusResult {
        signed_in: key.is_some(),
        account: account.as_ref().map(|account| CloudAccount {
            email: account.email.clone(),
            provider: account.provider.clone(),
        }),
        key_hint: key.as_ref().map(ApiKey::to_string),
        revocation_pending: secrets(state)
            .load(CloudSecret::PendingRevocation)
            .ok()
            .flatten()
            .is_some(),
        limits: limits(state),
        notices: lock(&state.cloud().notices).clone(),
        available: Some(gateway(state).is_ok_and(|origin| is_public(&origin))),
    }
}

/// The local caps recorded in `<data>/cloud/limits.json` (none when there is no file that
/// carries this computer's signature).
pub(crate) fn limits(state: &DaemonState) -> CloudLimits {
    caps::read(state).unwrap_or_default()
}

/// Whether the caps cannot be trusted while a key is stored: setting them then is a reset, which
/// takes the same gate as raising one.
pub(crate) fn needs_reset(state: &DaemonState) -> bool {
    stored_key(state).is_some() && caps::read(state).is_err()
}

/// Whether `next` raises any cap of `current`: a larger amount, a cap removed, or the local API
/// allowed. A call that raises one is a raise as a whole.
pub(crate) fn raises(current: &CloudLimits, next: &CloudLimits) -> bool {
    let looser = |now: Option<i64>, then: Option<i64>| match (now, then) {
        (Some(_), None) => true,
        (Some(now), Some(then)) => then > now,
        (None, _) => false,
    };
    looser(current.per_session_micro, next.per_session_micro)
        || looser(current.daily_micro, next.daily_micro)
        || looser(current.monthly_micro, next.monthly_micro)
        || (!current.allow_local_api && next.allow_local_api)
}

/// `cloud.set_limits`, after its gate: records `next`, signed.
pub(crate) fn set_limits(state: &DaemonState, next: &CloudLimits) -> Result<(), ErrorObject> {
    for amount in [next.per_session_micro, next.daily_micro, next.monthly_micro]
        .into_iter()
        .flatten()
    {
        if amount < 0 {
            return Err(invalid("a cap is an amount of zero or more"));
        }
    }
    // The account view shows the caps.
    *lock(&state.cloud().usage) = None;
    caps::write(state, next).map_err(internal)
}

/// `cloud.open_top_up`: the portal's page in the system browser.
pub(crate) fn open_top_up(
    state: &DaemonState,
    params: &CloudOpenTopUpParams,
) -> CloudOpenTopUpResult {
    let url = match params.page {
        // Older clients can request checkout pages. Only the account dashboard exists.
        // The response reports whether the browser opened, never a purchase.
        CloudPortalPage::TopUp | CloudPortalPage::Subscribe | CloudPortalPage::Account => {
            format!("{PORTAL_URL}/portal")
        }
    };
    let opened = match state.cloud().opener().open(&url) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "could not open the Imperium Cloud portal");
            false
        }
    };
    CloudOpenTopUpResult { url, opened }
}

/// `cloud.usage`: the gateway's charged usage.
pub(crate) async fn usage(
    state: Arc<DaemonState>,
    params: CloudUsageParams,
) -> Result<CloudUsageResult, ErrorObject> {
    if params.group_by.as_deref() == Some(account::ACCOUNT_VIEW) {
        return account::view(state, params).await;
    }
    let key = stored_key(&state).ok_or_else(|| invalid(NOT_SIGNED_IN))?;
    if let Some((at, asked, answer)) = &*lock(&state.cloud().usage)
        && *asked == params
        && at.elapsed() < USAGE_CACHE
    {
        return Ok(answer.clone());
    }
    for date in [&params.from, &params.to].into_iter().flatten() {
        if !imperium_cloud_client::account::is_date(date) {
            return Err(invalid("dates are YYYY-MM-DD"));
        }
    }
    let group_by = match params.group_by.as_deref() {
        None | Some("model") => UsageGroupBy::Model,
        Some("day") => UsageGroupBy::Day,
        Some("key") => UsageGroupBy::Key,
        Some(other) => {
            return Err(invalid(format!(
                "group_by is model, day or key, not {other:?}"
            )));
        }
    };
    let origin = gateway(&state).map_err(invalid)?;
    let mut query = vec![(
        "group_by",
        serde_json::to_value(group_by)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
    )];
    if let Some(from) = &params.from {
        query.push(("from", from.clone()));
    }
    if let Some(to) = &params.to {
        query.push(("to", to.clone()));
    }
    let url = format!("{origin}{}?{}", routes::USAGE, form(&query));
    let (status, body) = with_key(http().map_err(internal)?.get(&url), &key)
        .await
        .map_err(internal)?;
    if status != 200 {
        return Err(internal(gateway_refusal(status)));
    }
    let report: UsageReport = serde_json::from_str(&body)
        .map_err(|_| internal("Imperium Cloud sent usage this daemon cannot read"))?;
    let answer = CloudUsageResult {
        currency: report.currency.code().to_string(),
        group_by: serde_json::to_value(report.group_by)
            .ok()
            .and_then(|value| value.as_str().map(str::to_string))
            .unwrap_or_default(),
        rows: report
            .rows
            .into_iter()
            .map(|row| CloudUsageRow {
                group: row.group,
                requests: row.requests,
                prompt_tokens: row.prompt_tokens,
                completion_tokens: row.completion_tokens,
                charged_micro: row.charged_micro,
                estimated: row.estimated,
            })
            .collect(),
        total_charged_micro: report.total_charged_micro,
        total_charged_display: report.total_charged_display,
    };
    *lock(&state.cloud().usage) = Some((std::time::Instant::now(), params, answer.clone()));
    Ok(answer)
}

/// A sentence for a status the gateway answered an account call with.
fn gateway_refusal(status: u16) -> String {
    match status {
        401 => "Imperium Cloud no longer accepts this computer's key (revoked, or unused for 90 \
                days): sign in again"
            .into(),
        429 => "Imperium Cloud asked to slow down; try again shortly".into(),
        _ => format!("Imperium Cloud answered {status}"),
    }
}

/// `cloud.sign_in_start`. A sign-in still running is declined first (and any key it holds
/// revoked), so two can never race to store a key.
pub(crate) async fn sign_in_start(
    state: Arc<DaemonState>,
    params: CloudSignInStartParams,
) -> Result<CloudSignInStarted, ErrorObject> {
    if !params.accepted_disclosure {
        return Err(invalid(
            "read and accept the Imperium Cloud disclosure before signing in",
        ));
    }
    if stored_key(&state).is_some() {
        return Err(invalid(
            "this computer is already signed in to Imperium Cloud: sign out first (`imperium \
             cloud logout`)",
        ));
    }
    let origin = gateway(&state).map_err(invalid)?;
    if !is_public(&origin) {
        return Err(invalid("Imperium Cloud is not open yet"));
    }
    let earlier: Vec<String> = lock(&state.cloud().sign_ins).keys().cloned().collect();
    abandon(&state, &earlier);
    let timeout = state.cloud().timing().sign_in;
    let (sign_in, started) = match params.flow {
        CloudSignInFlow::Loopback => {
            let (sign_in, url) =
                sign_in::start_loopback(Arc::downgrade(&state), origin, device_name(), timeout)
                    .await
                    .map_err(internal)?;
            let browser_opened = match state.cloud().opener().open(&url) {
                Ok(()) => true,
                Err(error) => {
                    tracing::warn!(%error, "could not open the system browser for sign-in");
                    false
                }
            };
            let started = CloudSignInStarted {
                sign_in_id: sign_in.id.clone(),
                flow: CloudSignInFlow::Loopback,
                authorization_url: Some(url),
                browser_opened,
                user_code: None,
                verification_uri: None,
                verification_uri_complete: None,
                expires_in_s: timeout.as_secs(),
            };
            (sign_in, started)
        }
        CloudSignInFlow::Device => {
            let (sign_in, device) =
                sign_in::start_device(Arc::downgrade(&state), origin, device_name(), timeout)
                    .await
                    .map_err(internal)?;
            let started = CloudSignInStarted {
                sign_in_id: sign_in.id.clone(),
                flow: CloudSignInFlow::Device,
                authorization_url: None,
                browser_opened: false,
                user_code: Some(device.user_code),
                verification_uri: Some(device.verification_uri),
                verification_uri_complete: device.verification_uri_complete,
                expires_in_s: device.expires_in.min(timeout.as_secs()),
            };
            (sign_in, started)
        }
    };
    lock(&state.cloud().sign_ins).insert(sign_in.id.clone(), sign_in);
    tracing::info!(flow = ?params.flow, "an Imperium Cloud sign-in started");
    Ok(started)
}

/// `cloud.sign_in_poll` for a sign-in this connection started.
pub(crate) async fn sign_in_poll(
    state: Arc<DaemonState>,
    params: CloudSignInPollParams,
) -> Result<CloudSignInPollResult, ErrorObject> {
    let sign_in = lock(&state.cloud().sign_ins)
        .get(&params.sign_in_id)
        .cloned()
        .ok_or_else(|| invalid("no such sign-in on this connection"))?;
    match params.confirm {
        Some(true) => {
            if let Some((key, account)) = sign_in.take_for_confirmation() {
                match confirm(&state, &key, &account).await {
                    Ok(()) => sign_in.finish(sign_in::Phase::SignedIn(account)),
                    Err(error) => {
                        tracing::warn!(%error, "an Imperium Cloud sign-in could not be stored");
                        revoke_or_queue(&state, sign_in.origin(), key).await;
                        sign_in.finish(sign_in::Phase::Failed(format!(
                            "the key could not be stored, so it was revoked: {error}"
                        )));
                    }
                }
            }
        }
        Some(false) => {
            if let Some(key) = sign_in.decline() {
                revoke_or_queue(&state, sign_in.origin(), key).await;
            }
        }
        None => {}
    }
    Ok(sign_in.poll())
}

/// Ends the sign-ins `ids` (their connection closed, or a new sign-in started): each one still
/// waiting is stopped, and a key waiting for confirmation is revoked.
pub(crate) fn abandon(state: &DaemonState, ids: &[String]) {
    let removed: Vec<Arc<sign_in::SignIn>> = {
        let mut sign_ins = lock(&state.cloud().sign_ins);
        ids.iter().filter_map(|id| sign_ins.remove(id)).collect()
    };
    for sign_in in removed {
        if let Some(key) = sign_in.decline()
            && let Some(state) = state.this()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let origin = sign_in.origin().to_string();
            runtime.spawn(async move { revoke_or_queue(&state, &origin, key).await });
        }
    }
}

/// Stores a confirmed key: the keychain, then `[endpoints.imperium]` with only the reference,
/// then who it belongs to. Undone (the key deleted) when a step fails.
async fn confirm(
    state: &Arc<DaemonState>,
    key: &ApiKey,
    account: &AccountInfo,
) -> Result<(), String> {
    let _keys = state.cloud().keys.lock().await;
    let secrets = secrets(state);
    if secrets
        .load(CloudSecret::Key)
        .map_err(|error| error.to_string())?
        .is_some()
    {
        return Err("this computer is already signed in".into());
    }
    secrets
        .store(CloudSecret::Key, key.expose_secret())
        .map_err(|error| format!("could not store the key in the keychain: {error}"))?;
    let undo = |error: String| {
        let _ = secrets.delete(CloudSecret::Key);
        let _ = imperium_config::remove_imperium_endpoint(state.paths(), std::env::vars());
        error
    };
    imperium_config::save_imperium_endpoint(state.paths(), std::env::vars())
        .map_err(|error| undo(format!("could not save [endpoints.imperium]: {error}")))?;
    write_json(
        &account_file(state),
        &AccountRecord {
            email: account.email.clone(),
            provider: provider_name(account.provider),
            key_hint: key.to_string(),
        },
    )
    .map_err(undo)?;
    caps::write(state, &caps::defaults()).map_err(undo)?;
    crate::onboarding::apply_saved(state, |next, fresh| {
        next.endpoints.clone_from(&fresh.endpoints);
    })
    .map_err(|error| undo(error.message))?;
    tracing::info!(
        key = %key,
        provider = %provider_name(account.provider),
        "signed in to Imperium Cloud"
    );
    start_notices(state);
    Ok(())
}

/// `cloud.sign_out`: revoke at the gateway first, then delete the key and the endpoint entry.
pub(crate) async fn sign_out(state: Arc<DaemonState>) -> Result<CloudSignOutResult, ErrorObject> {
    let ids: Vec<String> = lock(&state.cloud().sign_ins).keys().cloned().collect();
    abandon(&state, &ids);
    let _keys = state.cloud().keys.lock().await;
    if let Some(task) = lock(&state.cloud().notice_task).take() {
        task.abort();
    }
    let secrets = secrets(&state);
    let stored = secrets
        .load(CloudSecret::Key)
        .map_err(|error| internal(error.to_string()))?;
    let key = stored.as_deref().and_then(|text| ApiKey::parse(text).ok());
    let mut result = CloudSignOutResult {
        was_signed_in: stored.is_some(),
        revoked: false,
        revocation_pending: false,
    };
    if let Some(key) = key {
        let origin = gateway(&state)
            .unwrap_or_else(|_| imperium_cloud_client::origin(&cloud_host::default_base_url()));
        match revoke(&origin, &key).await {
            Ok(()) => result.revoked = true,
            Err(error) => {
                tracing::warn!(%error, "Imperium Cloud could not be reached to revoke the key; the revocation is queued");
                queue_revocation(&state, &key).map_err(internal)?;
                result.revocation_pending = true;
            }
        }
    }
    if stored.is_some() {
        secrets
            .delete(CloudSecret::Key)
            .map_err(|error| internal(format!("could not delete the key: {error}")))?;
    }
    imperium_config::remove_imperium_endpoint(state.paths(), std::env::vars())
        .map_err(|error| internal(error.to_string()))?;
    let _ = std::fs::remove_file(account_file(&state));
    caps::forget(&state).map_err(internal)?;
    *state.cloud().catalogue.lock().await = None;
    crate::onboarding::apply_saved(&state, |next, fresh| {
        next.endpoints.clone_from(&fresh.endpoints);
    })?;
    lock(&state.cloud().notices).clear();
    *lock(&state.cloud().usage) = None;
    tracing::info!(
        revoked = result.revoked,
        queued = result.revocation_pending,
        "signed out of Imperium Cloud"
    );
    Ok(result)
}

/// `POST /v1/keys/self/revoke`. `Ok` when the key no longer works (a `401` says it already did
/// not); an error when the gateway could not be asked or did not say.
async fn revoke(origin: &str, key: &ApiKey) -> Result<(), String> {
    let url = format!("{origin}{}", routes::REVOKE_SELF);
    let (status, _) = with_key(http()?.post(&url), key).await?;
    match status {
        200 | 401 => Ok(()),
        status => Err(format!("Imperium Cloud answered {status}")),
    }
}

/// Revokes `key`, or queues the revocation when the gateway cannot be reached.
async fn revoke_or_queue(state: &Arc<DaemonState>, origin: &str, key: ApiKey) {
    if let Err(error) = revoke(origin, &key).await {
        tracing::warn!(%error, "an unconfirmed Imperium Cloud key could not be revoked; the revocation is queued");
        if let Err(error) = queue_revocation(state, &key) {
            tracing::error!(%error, "could not queue the revocation of an Imperium Cloud key");
        }
    }
}

/// Keeps `key` under `imperium.cloud.revoke_pending` (one key per line) and starts the retries.
fn queue_revocation(state: &Arc<DaemonState>, key: &ApiKey) -> Result<(), String> {
    let secrets = secrets(state);
    let mut pending = pending_revocations(&secrets);
    if !pending.contains(key) {
        pending.push(key.clone());
    }
    store_pending(&secrets, &pending)?;
    start_revoker(state);
    Ok(())
}

fn pending_revocations(secrets: &CloudSecrets) -> Vec<ApiKey> {
    secrets
        .load(CloudSecret::PendingRevocation)
        .ok()
        .flatten()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| ApiKey::parse(line.trim()).ok())
        .collect()
}

fn store_pending(secrets: &CloudSecrets, pending: &[ApiKey]) -> Result<(), String> {
    if pending.is_empty() {
        return secrets
            .delete(CloudSecret::PendingRevocation)
            .map(|_| ())
            .map_err(|error| error.to_string());
    }
    let text = pending
        .iter()
        .map(ApiKey::expose_secret)
        .collect::<Vec<_>>()
        .join("\n");
    secrets
        .store(CloudSecret::PendingRevocation, &text)
        .map_err(|error| format!("could not keep the key for its revocation: {error}"))
}

/// Retries the queued revocations after a short wait (30 s), then after a wait that doubles (up
/// to 15 minutes), until none is left. It contacts only the revoke route.
fn start_revoker(state: &Arc<DaemonState>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let mut slot = lock(&state.cloud().revoke_task);
    if slot.as_ref().is_some_and(|task| !task.is_finished()) {
        return;
    }
    let weak = Arc::downgrade(state);
    *slot = Some(runtime.spawn(async move {
        let mut wait = match weak.upgrade() {
            Some(state) => state.cloud().timing().revoke_first,
            None => return,
        };
        loop {
            tokio::time::sleep(wait).await;
            let Some(state) = weak.upgrade() else { return };
            let secrets = secrets(&state);
            let origin = imperium_cloud_client::origin(&cloud_host::default_base_url());
            let mut revoked = Vec::new();
            for key in pending_revocations(&secrets) {
                if revoke(&origin, &key).await.is_ok() {
                    revoked.push(key);
                }
            }
            // A key queued while this pass ran stays queued.
            let left: Vec<ApiKey> = pending_revocations(&secrets)
                .into_iter()
                .filter(|key| !revoked.contains(key))
                .collect();
            if let Err(error) = store_pending(&secrets, &left) {
                tracing::warn!(%error, "could not update the queued Imperium Cloud revocations");
            }
            if left.is_empty() {
                tracing::info!("the queued Imperium Cloud revocations went through");
                return;
            }
            wait = (wait * 2).min(REVOKE_RETRY_MAX);
        }
    }));
}

/// Reads the security notices now and then every few minutes, announcing each new one, while a
/// key is stored. Replaces a reader already running.
fn start_notices(state: &Arc<DaemonState>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let weak: Weak<DaemonState> = Arc::downgrade(state);
    let mut slot = lock(&state.cloud().notice_task);
    if let Some(task) = slot.take() {
        task.abort();
    }
    *slot = Some(runtime.spawn(async move {
        loop {
            let Some(state) = weak.upgrade() else { return };
            if stored_key(&state).is_none() {
                return;
            }
            if let Err(error) = read_notices(&state).await {
                tracing::info!(%error, "could not read the Imperium Cloud notices");
            }
            let wait = state.cloud().timing().notices;
            drop(state);
            tokio::time::sleep(wait).await;
        }
    }));
}

/// One read of `GET /v1/account/notices`: each notice not seen before is announced
/// (`cloud.notice`), and the list is kept for `cloud.status`.
async fn read_notices(state: &Arc<DaemonState>) -> Result<(), String> {
    let Some(key) = stored_key(state) else {
        return Ok(());
    };
    let origin = gateway(state)?;
    let url = format!("{origin}{}", routes::NOTICES);
    let (status, body) = with_key(http()?.get(&url), &key).await?;
    if status != 200 {
        return Err(gateway_refusal(status));
    }
    let list: NoticeList = serde_json::from_str(&body)
        .map_err(|_| "Imperium Cloud sent notices this daemon cannot read".to_string())?;
    let file = notices_file(state);
    let mut seen: SeenNotices = read_json(&file).unwrap_or_default();
    let wire: Vec<CloudNotice> = list
        .notices
        .iter()
        .map(|notice| CloudNotice {
            id: notice.id.clone(),
            kind: serde_json::to_value(notice.kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_string))
                .unwrap_or_else(|| "other".into()),
            message: redact(&notice.message).into_owned(),
            created_at: notice.created_at.clone(),
            portal_url: notice.portal_url.clone(),
        })
        .collect();
    let mut changed = false;
    // Oldest first, so they arrive in the order they happened.
    for notice in wire.iter().rev() {
        if !seen.seen.contains(&notice.id) {
            tracing::info!(kind = %notice.kind, "a new Imperium Cloud security notice");
            state.announce(CLOUD_NOTICE, notice);
            seen.seen.push(notice.id.clone());
            changed = true;
        }
    }
    *lock(&state.cloud().notices) = wire;
    if changed {
        let excess = seen.seen.len().saturating_sub(MAX_SEEN);
        seen.seen.drain(..excess);
        write_json(&file, &seen)?;
    }
    Ok(())
}

/// At daemon start: the notice reader when signed in, and the retries of queued revocations.
pub(crate) fn start(state: &Arc<DaemonState>) {
    if stored_key(state).is_some() {
        start_notices(state);
    }
    if !pending_revocations(&secrets(state)).is_empty() {
        start_revoker(state);
    }
}

/// The state a sign-in reports.
fn poll_result(
    state: CloudSignInState,
    account: Option<&AccountInfo>,
    message: Option<String>,
) -> CloudSignInPollResult {
    CloudSignInPollResult {
        state,
        account: account.map(wire_account),
        message,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_https_or_a_plain_loopback_address_without_credentials_is_opened() {
        for good in [
            "https://example.com/authorize?x=1",
            "http://127.0.0.1:8252/callback",
        ] {
            assert!(super::is_openable(good), "{good}");
        }
        for bad in [
            "http://127.0.0.1:x@evil.com/",
            "http://127.0.0.1:80@evil.com/",
            "http://user@127.0.0.1:8252/",
            "https://user:pw@example.com/",
            "http://localhost:8252/",
            "http://127.0.0.1/",
            "http://127.0.0.1.evil.com:8252/",
            "file:///etc/passwd",
            "https://exa mple.com/",
        ] {
            assert!(!super::is_openable(bad), "{bad}");
        }
    }

    use super::*;

    /// A daemon that stops while a sign-in waits for its confirmation keeps the minted key only
    /// to revoke it (`imperium.cloud.revoke_pending`), never as the device key.
    #[test]
    fn a_key_waiting_for_confirmation_is_queued_for_revoking_when_the_daemon_stops() {
        let store: Arc<dyn imperium_config::SecretStore> =
            Arc::new(imperium_config::MemorySecrets::new());
        let secrets = CloudSecrets::new(Arc::clone(&store));
        let key = ApiKey::from_body(
            imperium_cloud_client::key::KeyKind::Test,
            "aB3dE5gH7jK9mN1pQ3sT5vW7yZ012345",
        )
        .unwrap();
        let cloud = Cloud::new(secrets.clone());
        let sign_in = sign_in::SignIn::awaiting_for_tests(
            key.clone(),
            AccountInfo {
                email: "a@example.test".into(),
                provider: IdentityProvider::Google,
            },
        );
        lock(&cloud.sign_ins).insert(sign_in.id.clone(), sign_in);
        drop(cloud);
        assert_eq!(pending_revocations(&secrets), [key]);
        assert_eq!(secrets.load(CloudSecret::Key).unwrap(), None);
    }
}
