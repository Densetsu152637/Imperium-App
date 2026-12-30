//! A scriptable in-process fake of the Imperium Cloud gateway, for tests.
//!
//! It serves, over plain HTTP on a loopback port (it is a test fake, not TLS-only):
//!
//! - `POST /v1/chat/completions`, streaming (SSE with tool calls and a final usage chunk) and
//!   not, with an injectable mid-stream failure;
//! - `GET /v1/models` and the account routes (balance, usage, limits, notices), and
//!   `POST /v1/keys/self/revoke`;
//! - the authorization-code flow with PKCE `S256` and a loopback redirect, and the RFC 8628
//!   device flow (approve, deny, expire, `slow_down`);
//! - scripted `401`, `402`, `403`, `429`, `451`, `5xx`, and in-flight and charged `409` for a
//!   reused `Imperium-Request-Id` (the `409`s also arise naturally from the idempotency
//!   bookkeeping).
//!
//! Failures and flow outcomes are scripted two ways: from a test, with the `script_*` methods of
//! [`FakeCloud`], or per request with the `Imperium-Test-Scenario` header that the cloud contract suite
//! sends with a test key (see `imperium_cloud_client::scenario`). The fake records every request
//! (method, path, query, headers with the `Authorization` value redacted, body, status) so tests
//! can assert on them.
//!
//! Dev-only: only `[dev-dependencies]` may name this crate, and it is never in a release build.

#![warn(unreachable_pub)]

mod account;
mod chat;
mod oauth;
mod util;
mod world;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::HeaderMap;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use imperium_cloud_client::account::{Notice, NoticeKind};
use imperium_cloud_client::catalogue::ModelEntry;
use imperium_cloud_client::currency::Currency;
use imperium_cloud_client::error::Charge;
use imperium_cloud_client::key::{ApiKey, KeyKind};
use imperium_cloud_client::oauth::{IdentityProvider, SLOW_DOWN_STEP_SECS};
use imperium_cloud_client::policy::DataPolicy;
use imperium_cloud_client::routes;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use world::{KeyInfo, Shared, World};

pub use world::{AuthorizeOutcome, ChatFailure, DeviceOutcome, IdState, MidStreamKind, Recorded};

/// How the fake behaves; every field has a working default.
#[derive(Debug, Clone)]
pub struct FakeConfig {
    /// The account's billing currency.
    pub currency: Currency,
    /// Starting wallet balance in micro-units.
    pub balance_micro: i64,
    /// What every chat request is charged, in micro-units.
    pub request_cost_micro: i64,
    /// The account's default data policy.
    pub data_policy: DataPolicy,
    /// The catalogue; `None` uses [`default_models`].
    pub models: Option<Vec<ModelEntry>>,
    /// The email the token response names.
    pub account_email: String,
    /// The provider the token response names.
    pub account_provider: IdentityProvider,
    /// Seconds between device-flow polls the fake asks for.
    pub device_interval_secs: u64,
    /// Seconds a `slow_down` adds to the interval (RFC 8628 says five).
    pub slow_down_step_secs: u64,
    /// How long a `slow` request stays in flight.
    pub slow_hold: std::time::Duration,
}

impl Default for FakeConfig {
    fn default() -> Self {
        Self {
            currency: Currency::Usd,
            balance_micro: 50_000_000,
            request_cost_micro: 1_500,
            data_policy: DataPolicy::NoTraining,
            models: None,
            account_email: "tester@example.test".to_string(),
            account_provider: IdentityProvider::Google,
            device_interval_secs: 1,
            slow_down_step_secs: SLOW_DOWN_STEP_SECS,
            slow_hold: std::time::Duration::from_millis(1500),
        }
    }
}

/// The three catalogue entries the fake serves by default: one with a zero-retention route, one
/// without, and one whose only route trains on data (so it serves only `standard`).
pub fn default_models(currency: Currency) -> Vec<ModelEntry> {
    chat::default_models(currency)
}

/// A running fake; the server stops when this is dropped.
#[derive(Debug)]
pub struct FakeCloud {
    world: Shared,
    addr: SocketAddr,
    task: JoinHandle<()>,
    test_key: ApiKey,
}

impl Drop for FakeCloud {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeCloud {
    /// Starts a fake with the default configuration on an ephemeral loopback port.
    pub async fn start() -> Self {
        Self::start_with(FakeConfig::default()).await
    }

    /// Starts a fake with `config`.
    pub async fn start_with(config: FakeConfig) -> Self {
        let test_key = world::mint_key(KeyKind::Test);
        let mut world = World::new(config);
        world.keys.insert(
            test_key.expose_secret().to_string(),
            KeyInfo {
                label: "test key".to_string(),
            },
        );
        let world: Shared = Arc::new(std::sync::Mutex::new(world));
        let app = Router::new()
            .route(routes::CHAT_COMPLETIONS, post(chat::completions))
            .route(routes::MODELS, get(chat::models))
            .route(routes::BALANCE, get(account::balance))
            .route(routes::USAGE, get(account::usage))
            .route(routes::LIMITS, get(account::limits))
            .route(routes::NOTICES, get(account::notices))
            .route(routes::REVOKE_SELF, post(account::revoke_self))
            .route(routes::OAUTH_AUTHORIZE, get(oauth::authorize))
            .route(routes::OAUTH_TOKEN, post(oauth::token))
            .route(routes::OAUTH_DEVICE_CODE, post(oauth::device_code))
            .route(routes::HEALTHZ, get(|| async { "ok" }))
            .layer(middleware::from_fn_with_state(world.clone(), record))
            .with_state(world.clone());
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local address");
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            world,
            addr,
            task,
            test_key,
        }
    }

    /// The service origin to give a client or the contract suite (no `/v1` suffix).
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// An `imk_test_` key the fake accepts, with every scenario hook enabled.
    pub fn test_key(&self) -> &ApiKey {
        &self.test_key
    }

    fn w(&self) -> std::sync::MutexGuard<'_, World> {
        self.world.lock().expect("fake world lock")
    }

    /// Every request received so far, oldest first.
    pub fn requests(&self) -> Vec<Recorded> {
        self.w().requests.clone()
    }

    /// The requests whose path is `path`.
    pub fn requests_to(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.path == path)
            .collect()
    }

    /// Forgets the recorded requests.
    pub fn clear_requests(&self) {
        self.w().requests.clear();
    }

    /// Queues a failure for a later chat request: the next request that gets past
    /// authentication and idempotency checks takes it (queued failures are taken in order).
    pub fn script_chat(&self, failure: ChatFailure) {
        self.w().chat_script.push_back(failure);
    }

    /// Presets how the fake sees a reused request id for `key`: in flight (a `409` without a
    /// charge) or charged (a `409` carrying the charge).
    pub fn script_request_id(&self, key: &ApiKey, request_id: &str, state: IdState) {
        self.w().ids.insert(
            (key.expose_secret().to_string(), request_id.to_string()),
            state,
        );
    }

    /// Queues the outcome of a later `GET /oauth/authorize` (default: approve).
    pub fn script_authorize(&self, outcome: AuthorizeOutcome) {
        self.w().authorize_script.push_back(outcome);
    }

    /// Queues the outcome of a later device-code request (default: approve).
    pub fn script_device(&self, outcome: DeviceOutcome) {
        self.w().device_script.push_back(outcome);
    }

    /// Sets the wallet balance in micro-units.
    pub fn set_balance(&self, micro: i64) {
        self.w().balance_micro = micro;
    }

    /// The wallet balance in micro-units.
    pub fn balance(&self) -> i64 {
        self.w().balance_micro
    }

    /// Sets the account's default data policy.
    pub fn set_data_policy(&self, policy: DataPolicy) {
        self.w().cfg.data_policy = policy;
    }

    /// Adds a security notice to `GET /v1/account/notices`.
    pub fn push_notice(&self, kind: NoticeKind, message: &str) {
        let mut world = self.w();
        let id = world.next_id("notice");
        world.notices.insert(
            0,
            Notice {
                id,
                kind,
                message: message.to_string(),
                created_at: util::rfc3339_now(),
                portal_url: Some("https://account.example.test/notices".to_string()),
            },
        );
    }

    /// What the ledger charged so far, newest last: `(model, charge)`.
    pub fn charges(&self) -> Vec<(String, Charge)> {
        self.w()
            .charges
            .iter()
            .map(|entry| (entry.model.clone(), entry.charge))
            .collect()
    }

    /// How many keys the sign-in flows have minted (the test key is not counted).
    pub fn minted_keys(&self) -> u64 {
        self.w().minted
    }

    /// Whether `key` is currently accepted (minted by a flow and not revoked, or the test key).
    pub fn key_is_active(&self, key: &ApiKey) -> bool {
        self.w().keys.contains_key(key.expose_secret())
    }
}

/// Records each request before the handler runs and its status after.
async fn record(State(world): State<Shared>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap_or_default();
    let seq = {
        let mut world = world.lock().expect("fake world lock");
        world.seq += 1;
        let seq = world.seq;
        let recorded = Recorded {
            seq,
            method: parts.method.to_string(),
            path: parts.uri.path().to_string(),
            query: parts.uri.query().unwrap_or("").to_string(),
            headers: redacted_headers(&parts.headers),
            body: String::from_utf8_lossy(&bytes).into_owned(),
            status: 0,
        };
        world.requests.push(recorded);
        seq
    };
    let request = Request::from_parts(parts, Body::from(bytes));
    let response = next.run(request).await;
    let status = response.status().as_u16();
    let mut world = world.lock().expect("fake world lock");
    if let Some(entry) = world
        .requests
        .iter_mut()
        .rev()
        .find(|entry| entry.seq == seq)
    {
        entry.status = status;
    }
    response
}

/// Header pairs with lower-case names; the `Authorization` value keeps only a redacted key.
fn redacted_headers(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let text = String::from_utf8_lossy(value.as_bytes()).into_owned();
            let shown = if name.as_str() == "authorization" {
                match text.strip_prefix("Bearer ").map(ApiKey::parse) {
                    Some(Ok(key)) => format!("Bearer {key}"),
                    Some(Err(_)) => "Bearer <not a valid key>".to_string(),
                    None => "<redacted>".to_string(),
                }
            } else {
                text
            };
            (name.as_str().to_string(), shown)
        })
        .collect()
}
