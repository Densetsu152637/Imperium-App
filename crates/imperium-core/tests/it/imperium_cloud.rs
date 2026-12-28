//! The `imperium` endpoint kind through the daemon: a session
//! on `imperium:` runs against the fake gateway, budgets count the gateway's charge, the key
//! goes only to the locked host, and with no `imperium` endpoint nothing connects (G1).

use crate::common::rpc::immediate_value as call;

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, StatusCode};
use axum::routing::post;
use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, SecretStore};
use imperium_core::{Connection, DaemonState};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

const MODEL: &str = "anthropic/claude-test";

/// Forwards to the fake without the tools a session always offers (the fake answers a request
/// that offers tools with a call to the first one), keeping headers and the answer.
async fn pass_through(
    fake: Arc<imperium_cloud_fake::FakeCloud>,
    conflict_micro: Option<i64>,
    strip_usage_after_first: bool,
) -> String {
    let upstream = fake.url();
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let http = reqwest::Client::new();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, body: Bytes| {
            let (http, upstream) = (http.clone(), upstream.clone());
            let (fake, first) = (Arc::clone(&fake), Arc::clone(&first));
            async move {
                // The gateway already ran and charged this call's id: its answer is lost.
                let is_first = first.swap(false, std::sync::atomic::Ordering::SeqCst);
                if let (Some(micro), true) = (conflict_micro, is_first) {
                    let id = headers["imperium-request-id"].to_str().unwrap().to_string();
                    fake.script_request_id(
                        fake.test_key(),
                        &id,
                        imperium_cloud_fake::IdState::Charged(
                            imperium_cloud_client::error::Charge {
                                cost_micro: micro,
                                currency: imperium_cloud_client::currency::Currency::Usd,
                            },
                        ),
                    );
                }
                let mut json: Value = serde_json::from_slice(&body).unwrap();
                json.as_object_mut().unwrap().remove("tools");
                let mut request = http
                    .post(format!("{upstream}/v1/chat/completions"))
                    .body(json.to_string());
                for (name, value) in &headers {
                    if !matches!(name.as_str(), "host" | "content-length") {
                        request = request.header(name, value);
                    }
                }
                let reply = request.send().await.unwrap();
                let status = StatusCode::from_u16(reply.status().as_u16()).unwrap();
                let mut out = HeaderMap::new();
                for (name, value) in reply.headers() {
                    if matches!(name.as_str(), "content-type" | "retry-after") {
                        out.insert(
                            HeaderName::from_bytes(name.as_str().as_bytes()).unwrap(),
                            value.clone(),
                        );
                    }
                }
                let mut answer = reply.bytes().await.unwrap();
                if strip_usage_after_first && !is_first {
                    // The stream ends with no usage chunk: a charged call of unknown cost.
                    let text = String::from_utf8_lossy(&answer).into_owned();
                    let kept: Vec<&str> = text
                        .split(
                            "

",
                        )
                        .filter(|event| !event.contains("\"usage\""))
                        .collect();
                    answer = Bytes::from(kept.join(
                        "

",
                    ));
                }
                (status, out, answer)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    origin
}

/// A plain model server that answers "Done." and counts nothing: the daemon's default model in
/// the tests that have no `imperium` endpoint.
async fn plain_model() -> String {
    crate::common::http::serve_completions(|| async {
        let text = json!({"choices":[{"delta":{"content":"Done."}}]});
        let usage = json!({"choices":[],"usage":{"prompt_tokens":6,"completion_tokens":4}});
        (
            [("content-type", "text/event-stream")],
            format!("data: {text}\n\ndata: {usage}\n\ndata: [DONE]\n\n"),
        )
    })
    .await
}

struct Daemon {
    state: Arc<DaemonState>,
    connection: Connection,
    warnings: Vec<String>,
    secrets: Arc<MemorySecrets>,
    _home: tempfile::TempDir,
}

fn daemon(config: &str, key: Option<&str>) -> Daemon {
    let home = tempfile::tempdir().unwrap();
    let paths = imperium_config::Paths::under(home.path());
    std::fs::create_dir_all(paths.config_dir()).unwrap();
    std::fs::write(
        paths.user_config_file(),
        format!("{config}\n[workflow]\nenabled = false\n[memory]\nenabled = false\n"),
    )
    .unwrap();
    let loaded = imperium_config::load(&paths, None, Vec::new()).unwrap();
    let warnings = loaded.warnings().to_vec();
    let settings = loaded.settings().unwrap();
    let secrets = Arc::new(MemorySecrets::new());
    if let Some(key) = key {
        CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
            .store(CloudSecret::Key, key)
            .unwrap();
    }
    let state = DaemonState::with_secrets(paths, settings, None, secrets.clone());
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(&state));
    call(
        &mut connection,
        1,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 6}}),
    );
    // Without caps signed by this computer every Imperium Cloud call is refused; sign-in writes
    // them, and these daemons start with the key already stored. No amount is capped here.
    if config.contains("kind = \"imperium\"") {
        call(&mut connection, 2, "cloud.set_limits", json!({}));
    }
    Daemon {
        state,
        connection,
        warnings,
        secrets,
        _home: home,
    }
}

async fn run_turn(daemon: &mut Daemon, id: i64) {
    if let Err(message) = try_turn(daemon, id).await {
        panic!("{message}");
    }
}

/// One turn on a new session; `Err` with the failure message when the turn failed.
async fn try_turn(daemon: &mut Daemon, id: i64) -> Result<(), String> {
    let created = call(&mut daemon.connection, id, "session.create", json!({}));
    let session_id = created["session_id"].as_str().unwrap().to_string();
    let session = daemon.state.session(&session_id).unwrap();
    let mut events = session.subscribe();
    call(
        &mut daemon.connection,
        id + 1,
        "session.send",
        json!({"session_id": session_id, "text": "say hello"}),
    );
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match events.recv().await.unwrap().event {
                SessionEvent::TurnCompleted { .. } => return Ok(()),
                SessionEvent::TurnFailed { message, .. } => return Err(message),
                _ => {}
            }
        }
    })
    .await
    .expect("the turn ends within 30 s")
}

/// `budgets.get`'s used cost of the first budget once it equals `want` (the booking arrives
/// through the event stream), or the last value seen.
async fn used_cost(daemon: &mut Daemon, want: f64) -> f64 {
    let mut last = -1.0;
    for _ in 0..100 {
        let status = call(&mut daemon.connection, 90, "budgets.get", json!({}));
        last = status["status"][0]["cost_usd_used"]
            .as_f64()
            .unwrap_or(-1.0);
        if (last - want).abs() < 1e-9 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    last
}

fn endpoint_budget(action: &str, cost: f64) -> String {
    format!(
        "[budgets]\nlimits = [{{ id = \"cloud\", scope = \"endpoint\", target = \"imperium\", \
         window = \"daily\", cost_usd = {cost}, action = \"{action}\" }}]\n"
    )
}

fn cloud_config(origin: &str, extra: &str) -> String {
    format!(
        "[models]\ndefault = \"imperium:{MODEL}\"\n[endpoints.imperium]\nkind = \"imperium\"\n\
         base_url = \"{origin}/v1\"\n{extra}"
    )
}

/// A session on `imperium:` through the daemon: the key comes from the secret store (through
/// `CloudSecrets` only), the usage and the budget count the gateway's charge, and a price on the
/// row is ignored with a warning.
#[tokio::test]
async fn a_session_runs_on_the_gateway_and_budgets_count_its_charge() {
    let fake = Arc::new(imperium_cloud_fake::FakeCloud::start().await);
    let origin = pass_through(Arc::clone(&fake), None, false).await;
    imperium_api::cloud_host::allow_test_origin(&origin);
    let config = cloud_config(
        &origin,
        "[endpoints.imperium.pricing]\n\"anthropic/claude-test\" = { input_usd_per_mtok = 1000.0, output_usd_per_mtok = 1000.0 }\n\
         [budgets]\nlimits = [{ id = \"cloud\", scope = \"endpoint\", target = \"imperium\", window = \"daily\", cost_usd = 1.0, action = \"warn\" }]\n",
    );
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    assert!(
        daemon
            .warnings
            .iter()
            .any(|warning| warning.contains("pricing is ignored")),
        "{:?}",
        daemon.warnings
    );
    // The general store cannot read the key; the cloud handle can.
    assert!(daemon.secrets.load(&CloudSecret::Key.name()).is_err());
    run_turn(&mut daemon, 2).await;
    let charged = fake.charges();
    assert_eq!(charged.len(), 1);
    assert_eq!(charged[0].1.cost_micro, 1_500);
    // The budget counts the 1,500 micro-units, not the configured 1000-per-Mtok price.
    let status = loop {
        let status = call(&mut daemon.connection, 9, "budgets.get", json!({}));
        if status["status"][0]["cost_usd_used"].as_f64() == Some(0.0015) {
            break status;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(status["status"][0]["budget"]["target"], "imperium");
    let usage = call(
        &mut daemon.connection,
        10,
        "budgets.usage",
        json!({"days": 1}),
    );
    assert_eq!(usage["endpoints"][0]["key"], "imperium");
    let request = &fake.requests_to("/v1/chat/completions")[0];
    assert!(request.header("imperium-request-id").is_some());
}

/// G1: with the built-in host pointed at a recording fake, a full session with no `imperium`
/// endpoint records no connection, whatever else is in the secret store. The positive control
/// uses the same fake: an `imperium` endpoint with no `base_url` does reach the built-in host.
#[tokio::test]
async fn with_no_imperium_endpoint_a_full_session_connects_to_nothing() {
    let fake = imperium_cloud_fake::FakeCloud::start().await;
    imperium_api::cloud_host::set_test_default(&fake.url());
    assert_eq!(
        imperium_api::cloud_host::default_base_url(),
        format!("{}/v1", fake.url())
    );
    let url = plain_model().await;
    let config =
        format!("[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"{url}\"\n");
    // Even a stored key is never read or sent without the endpoint.
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    run_turn(&mut daemon, 2).await;
    assert!(daemon.state.resolve_model(Some("imperium:x/y")).is_err());
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());

    // Positive control: the endpoint with no base_url resolves to the built-in host (the fake).
    let config = format!(
        "[models]\ndefault = \"imperium:{MODEL}\"\n[endpoints.imperium]\nkind = \"imperium\"\n"
    );
    let mut with_endpoint = self::daemon(&config, Some(fake.test_key().expose_secret()));
    // A session offers tools, which the fake answers with a call, so the turn runs on to its step
    // limit; the point is that the request reached the fake.
    let _ = try_turn(&mut with_endpoint, 2).await;
    assert!(!fake.requests_to("/v1/chat/completions").is_empty());
}

/// A mid-stream gateway error is charged: the failed turn books the charge, so `budgets.get`
/// shows it.
#[tokio::test]
async fn a_charge_that_comes_with_a_failure_is_booked() {
    let fake = Arc::new(imperium_cloud_fake::FakeCloud::start().await);
    let origin = pass_through(Arc::clone(&fake), None, false).await;
    imperium_api::cloud_host::allow_test_origin(&origin);
    fake.script_chat(imperium_cloud_fake::ChatFailure::MidStream {
        after_chunks: 1,
        kind: imperium_cloud_fake::MidStreamKind::ErrorEvent,
    });
    let config = cloud_config(&origin, &endpoint_budget("warn", 1.0));
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    let failure = try_turn(&mut daemon, 2).await.unwrap_err();
    assert!(failure.contains("failed mid-stream"), "{failure}");
    assert!((used_cost(&mut daemon, 0.0015).await - 0.0015).abs() < 1e-9);
}

/// A charged conflict is booked before the call is made again; a budget it uses up stops the
/// turn there, so no second request is made.
#[tokio::test]
async fn a_charged_conflict_that_uses_up_a_budget_is_not_retried() {
    let fake = Arc::new(imperium_cloud_fake::FakeCloud::start().await);
    let origin = pass_through(Arc::clone(&fake), Some(5_000), false).await;
    imperium_api::cloud_host::allow_test_origin(&origin);
    let config = cloud_config(&origin, &endpoint_budget("block", 0.004));
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    let failure = try_turn(&mut daemon, 2).await.unwrap_err();
    assert!(!failure.is_empty());
    assert_eq!(
        fake.requests_to("/v1/chat/completions").len(),
        1,
        "no second request"
    );
    assert!((used_cost(&mut daemon, 0.005).await - 0.005).abs() < 1e-9);
}

/// Under its budget, the charged conflict's call is made once more, with a new id, and both
/// charges are booked.
#[tokio::test]
async fn a_charged_conflict_under_budget_is_retried_once_with_a_new_id() {
    let fake = Arc::new(imperium_cloud_fake::FakeCloud::start().await);
    let origin = pass_through(Arc::clone(&fake), Some(5_000), false).await;
    imperium_api::cloud_host::allow_test_origin(&origin);
    let config = cloud_config(&origin, &endpoint_budget("block", 1.0));
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    try_turn(&mut daemon, 2).await.unwrap();
    let ids: Vec<String> = fake
        .requests_to("/v1/chat/completions")
        .iter()
        .map(|request| request.header("imperium-request-id").unwrap().to_string())
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_ne!(ids[0], ids[1]);
    assert!((used_cost(&mut daemon, 0.0065).await - 0.0065).abs() < 1e-9);
}

/// T9: a changed `base_url` sends no key and no request; plain HTTP to the real host is refused.
#[tokio::test]
async fn a_changed_base_url_sends_no_key() {
    // A fake that was never named the host (an allowed port may come back after a fake drops).
    let mut stranger = imperium_cloud_fake::FakeCloud::start().await;
    while imperium_api::cloud_host::is_cloud_host(&stranger.url()) {
        stranger = imperium_cloud_fake::FakeCloud::start().await;
    }
    let key = stranger.test_key().expose_secret().to_string();
    for url in [
        stranger.url(),
        "http://api.imperium-cloud.invalid".to_string(),
    ] {
        let daemon = daemon(&cloud_config(&url, ""), Some(&key));
        assert!(
            daemon
                .warnings
                .iter()
                .any(|w| w.contains("its key is left out")),
            "{:?}",
            daemon.warnings
        );
        assert!(
            daemon
                .state
                .resolve_model(Some(&format!("imperium:{MODEL}")))
                .is_err()
        );
    }
    assert!(stranger.requests().is_empty());
}

/// T9: an `openai` endpoint whose `api_key` names `imperium.cloud` is refused at load and sends
/// nothing.
#[tokio::test]
async fn an_openai_endpoint_naming_the_cloud_key_is_refused_and_sends_nothing() {
    let fake = imperium_cloud_fake::FakeCloud::start().await;
    let config = format!(
        "[models]\ndefault = \"router:m\"\n[endpoints.router]\nbase_url = \"{}/v1\"\n\
         api_key = {{ secret = \"imperium.cloud\" }}\n",
        fake.url()
    );
    let daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    assert!(
        daemon
            .warnings
            .iter()
            .any(|w| w.starts_with("endpoints.router is left out")),
        "{:?}",
        daemon.warnings
    );
    assert!(daemon.state.resolve_model(Some("router:m")).is_err());
    assert!(fake.requests().is_empty());
}

/// A charged conflict (booked through the gate, no event) and a call with no readable charge (a
/// zero-token event of unknown cost) in one session are each booked exactly once, at their own
/// amount: nothing skips or doubles either.
#[tokio::test]
async fn a_conflict_and_an_unknown_cost_call_are_each_booked_once() {
    let fake = Arc::new(imperium_cloud_fake::FakeCloud::start().await);
    let origin = pass_through(Arc::clone(&fake), Some(5_000), true).await;
    imperium_api::cloud_host::allow_test_origin(&origin);
    let config = cloud_config(&origin, &endpoint_budget("warn", 1.0));
    let mut daemon = daemon(&config, Some(fake.test_key().expose_secret()));
    try_turn(&mut daemon, 2).await.unwrap();
    // The conflict's 0.005 once, and the retry (no usage chunk) adds a call but no cost.
    assert!((used_cost(&mut daemon, 0.005).await - 0.005).abs() < 1e-9);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let status = call(&mut daemon.connection, 91, "budgets.get", json!({}));
    assert!((status["status"][0]["cost_usd_used"].as_f64().unwrap() - 0.005).abs() < 1e-9);
    let usage = call(
        &mut daemon.connection,
        92,
        "budgets.usage",
        json!({"days": 1}),
    );
    let model = usage["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == format!("imperium:{MODEL}"))
        .expect("a row for the model")
        .clone();
    assert_eq!(model["calls"], 2, "{model}");
}
