//! The fake's shared state and the scripting types.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::http::HeaderMap;
use axum::response::Response;
use imperium_cloud_client::account::{Notice, NoticeKind};
use imperium_cloud_client::currency::Currency;
use imperium_cloud_client::error::{Charge, ErrorBody, ErrorCode};
use imperium_cloud_client::key::{ApiKey, BODY_LEN, KeyKind};
use imperium_cloud_client::scenario::{Scenario, TEST_SCENARIO_HEADER};
use serde::de::DeserializeOwned;

use crate::FakeConfig;
use crate::util::{api_error, random_base62};

pub(crate) type Shared = Arc<Mutex<World>>;

/// One request the fake received. The `Authorization` value keeps only the redacted key.
#[derive(Debug, Clone)]
pub struct Recorded {
    pub(crate) seq: u64,
    /// The HTTP method.
    pub method: String,
    /// The path, without the query.
    pub path: String,
    /// The raw query string.
    pub query: String,
    /// Header names (lower case) and values.
    pub headers: Vec<(String, String)>,
    /// The body as text.
    pub body: String,
    /// The status the fake answered with (`0` while the request is still being handled).
    pub status: u16,
}

impl Recorded {
    /// The first header named `name` (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The body parsed as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T, serde_json::Error> {
        serde_json::from_str(&self.body)
    }
}

/// How the fake sees a request id for one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdState {
    /// Still being served; a reuse gets `409 request_in_flight`.
    InFlight,
    /// Served and charged; a reuse gets `409 request_charged` with the charge.
    Charged(Charge),
}

/// A failure scripted for a chat request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatFailure {
    /// `401 invalid_api_key`.
    Unauthorized,
    /// `402 insufficient_balance`.
    InsufficientBalance,
    /// `402 cap_exceeded` naming the daily cap.
    CapExceeded,
    /// `403 data_policy_widening`.
    Forbidden,
    /// `429 rate_limited` with `Retry-After`.
    RateLimited {
        /// Seconds to wait.
        retry_after_secs: u64,
    },
    /// `451 no_route_for_policy`.
    NoRoute,
    /// `502 provider_error`.
    ProviderError,
    /// `503 service_unavailable`.
    Unavailable,
    /// A streamed answer that fails after `after_chunks` content chunks.
    MidStream {
        /// Content chunks sent before the failure.
        after_chunks: usize,
        /// How it fails.
        kind: MidStreamKind,
    },
}

/// How a streamed answer fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MidStreamKind {
    /// An error event, then the stream ends without `[DONE]`.
    ErrorEvent,
    /// The connection is dropped.
    Disconnect,
}

/// How the next authorization request ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizeOutcome {
    /// Redirect with a code and the sent `state`.
    Approve,
    /// Redirect with `error=access_denied`.
    Deny,
    /// Redirect with a code and a `state` that is not the one sent.
    WrongState,
    /// An existing account whose provider (Google) session is live but which gives no passkey
    /// assertion: the consent page mints nothing and the redirect carries
    /// `error=access_denied`, so no code exists to exchange (a provider session
    /// alone is never enough).
    NoPasskey,
}

/// How a device code ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceOutcome {
    /// Pending once, then approved.
    Approve,
    /// Pending once, then `access_denied`.
    Deny,
    /// `expired_token` at the first poll.
    Expire,
    /// `slow_down` at the first poll, then approved.
    SlowDown,
}

#[derive(Debug)]
pub(crate) struct KeyInfo {
    pub(crate) label: String,
}

#[derive(Debug)]
pub(crate) struct AuthCode {
    pub(crate) client_id: String,
    pub(crate) challenge: String,
    pub(crate) redirect_uri: String,
    pub(crate) created: Instant,
    pub(crate) used: bool,
}

#[derive(Debug)]
pub(crate) struct DeviceGrant {
    pub(crate) outcome: DeviceOutcome,
    pub(crate) interval_secs: u64,
    pub(crate) last_poll: Option<Instant>,
    pub(crate) accepted_polls: u32,
    pub(crate) polls: u32,
    pub(crate) expires: Instant,
}

#[derive(Debug)]
pub(crate) struct ChargeEntry {
    pub(crate) model: String,
    pub(crate) key_label: String,
    pub(crate) day: String,
    pub(crate) charge: Charge,
    pub(crate) prompt_tokens: u64,
    pub(crate) completion_tokens: u64,
}

#[derive(Debug)]
pub(crate) struct World {
    pub(crate) cfg: FakeConfig,
    pub(crate) keys: HashMap<String, KeyInfo>,
    pub(crate) balance_micro: i64,
    pub(crate) ids: HashMap<(String, String), IdState>,
    pub(crate) chat_script: VecDeque<ChatFailure>,
    pub(crate) authorize_script: VecDeque<AuthorizeOutcome>,
    pub(crate) device_script: VecDeque<DeviceOutcome>,
    pub(crate) codes: HashMap<String, AuthCode>,
    pub(crate) devices: HashMap<String, DeviceGrant>,
    pub(crate) notices: Vec<Notice>,
    pub(crate) charges: Vec<ChargeEntry>,
    pub(crate) requests: Vec<Recorded>,
    pub(crate) seq: u64,
    /// Keys minted by a sign-in flow so far.
    pub(crate) minted: u64,
    counter: u64,
}

impl World {
    pub(crate) fn new(cfg: FakeConfig) -> Self {
        let notice = Notice {
            // Ids from `next_id` start at `notice-1`.
            id: "notice-0".to_string(),
            kind: NoticeKind::CapChange,
            message: format!(
                "Your daily cap changed to {}.",
                cfg.currency.format_micro(20_000_000)
            ),
            created_at: crate::util::rfc3339_now(),
            portal_url: Some("https://account.example.test/limits".to_string()),
        };
        Self {
            balance_micro: cfg.balance_micro,
            cfg,
            keys: HashMap::new(),
            ids: HashMap::new(),
            chat_script: VecDeque::new(),
            authorize_script: VecDeque::new(),
            device_script: VecDeque::new(),
            codes: HashMap::new(),
            devices: HashMap::new(),
            notices: vec![notice],
            charges: Vec::new(),
            requests: Vec::new(),
            seq: 0,
            minted: 0,
            counter: 0,
        }
    }

    pub(crate) fn next_id(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}-{}", self.counter)
    }

    pub(crate) fn currency(&self) -> Currency {
        self.cfg.currency
    }

    /// Mints a test key the fake then accepts.
    pub(crate) fn mint_active_key(&mut self, label: &str) -> ApiKey {
        let key = mint_key(KeyKind::Test);
        self.minted += 1;
        self.keys.insert(
            key.expose_secret().to_string(),
            KeyInfo {
                label: label.to_string(),
            },
        );
        key
    }
}

/// A fresh random key of `kind`.
pub(crate) fn mint_key(kind: KeyKind) -> ApiKey {
    ApiKey::from_body(kind, &random_base62(BODY_LEN)).expect("32 base62 characters")
}

/// The key a request presents, when it is a known, valid one.
pub(crate) fn authenticate(world: &World, headers: &HeaderMap) -> Option<ApiKey> {
    let value = headers.get("authorization")?.to_str().ok()?;
    let key = ApiKey::parse(value.strip_prefix("Bearer ")?).ok()?;
    world.keys.contains_key(key.expose_secret()).then_some(key)
}

/// `401` for a missing, malformed, unknown or revoked key.
pub(crate) fn unauthorized() -> Response {
    api_error(
        &ErrorBody::new(ErrorCode::InvalidApiKey, "invalid or revoked API key"),
        None,
    )
}

/// The scenario a request asks for. Honoured only when the request carries a known test key.
pub(crate) fn scenario_of(key: Option<&ApiKey>, headers: &HeaderMap) -> Option<Scenario> {
    key.filter(|key| key.kind() == KeyKind::Test)?;
    headers
        .get(TEST_SCENARIO_HEADER.to_ascii_lowercase())?
        .to_str()
        .ok()?
        .parse()
        .ok()
}
