//! Which way the MCP server reaches the daemon, and the daemon's gate on choosing a session's
//! Ratio profile: only a process of the user's own on the local socket may, so the server
//! connects only over that socket, and a client on loopback TCP is still refused. Nothing here stands in for
//! the user (`treat_every_caller_as_the_user_for_tests` is set only in the process of its own that
//! `http_delete_closes_the_bridge_of_its_session` starts, where no other test runs).
//!
//! And the HTTP transport (`mcp-serve --http`): who is let in, and what ends a session.

mod support;

use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use imperium_cli::client::{Client, ClientError, Route};
use imperium_cli::mcp_bridge::BridgeOptions;
use imperium_cli::mcp_serve::Reconnect;
use imperium_cli::mcp_serve::http::{self, HttpOptions};
use imperium_protocol::discovery::DaemonEndpoint;
use serde_json::{Value, json};
use support::mcp::{Mcp, config, daemon_with, me, running_profile, start_daemon};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

#[tokio::test]
async fn the_mcp_server_connects_over_the_local_socket_only() {
    let data = tempfile::tempdir().unwrap();
    let endpoint = start_daemon(daemon_with(&config(true), data.path()), data.path(), true).await;
    let mut mcp = Mcp::start(&endpoint, Route::Socket).await;
    assert!(mcp.on_local_socket);

    // The daemon sees the connection on its socket: the refusal is not the loopback one (here
    // the caller is the daemon's own process, which is no person either).
    let project = tempfile::tempdir().unwrap();
    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": project.path(), "profile": "emperor"}),
        )
        .await;
    assert!(error.contains("-32005"), "{error}");
    assert!(!error.contains("loopback TCP"), "{error}");

    // A socket that does not answer is an error on this route, never a fallback to TCP, and
    // the error says the daemon runs (its URL answers) while its socket refused; the ordinary
    // route falls back.
    let mut dead = endpoint.clone();
    dead.socket = Some(missing_socket(data.path()));
    #[cfg(windows)]
    assert!(dead.socket.as_deref().unwrap().starts_with(r"\\.\pipe\"));
    let error = Client::connect_via(&dead, me(), Route::Socket)
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::LocalSocket(_)), "{error}");
    assert!(error.to_string().contains("is running"), "{error}");
    let fallback = Client::connect_via(&dead, me(), Route::SocketFirst)
        .await
        .unwrap();
    assert!(!fallback.on_local_socket());

    // On Windows the daemon's real pipe, served by another process than the endpoint names, is
    // opened and then refused before the token is sent: the route reached the pipe itself.
    #[cfg(windows)]
    {
        let mut other = endpoint.clone();
        other.pid = other.pid.wrapping_add(4);
        let error = Client::connect_via(&other, me(), Route::Socket)
            .await
            .unwrap_err();
        assert!(matches!(error, ClientError::LocalSocket(_)), "{error}");
        assert!(error.to_string().contains("not the daemon"), "{error}");
    }
}

#[tokio::test]
async fn a_client_on_loopback_tcp_may_not_choose_a_profile() {
    let data = tempfile::tempdir().unwrap();
    let endpoint = start_daemon(daemon_with(&config(true), data.path()), data.path(), false).await;
    let mut mcp = Mcp::start(&endpoint, Route::Socket).await;
    assert!(
        !mcp.on_local_socket,
        "an endpoint with no socket is reached over TCP"
    );
    let project = tempfile::tempdir().unwrap();

    let error = mcp
        .refused(
            "start_session",
            json!({"project_dir": project.path(), "profile": "emperor"}),
        )
        .await;
    assert!(error.contains("-32005"), "{error}");
    assert!(error.contains("local socket"), "{error}");

    // The default is no request of the caller's: it falls back to the native loop and says why.
    let started = mcp
        .ok("start_session", json!({"project_dir": project.path()}))
        .await;
    assert_eq!(started["profile"], "native");
    let note = started["note"].as_str().unwrap();
    assert!(note.contains("local socket"), "{note}");
    let id = started["session_id"].as_str().unwrap();
    assert_eq!(
        running_profile(&endpoint, id).await.as_deref(),
        Some("native")
    );
}

/// A local socket address nothing listens on: a named pipe's on Windows, a file's elsewhere.
fn missing_socket(data: &std::path::Path) -> String {
    if cfg!(windows) {
        format!(r"\\.\pipe\imperium-test-missing-{}", std::process::id())
    } else {
        data.join("missing.sock").to_string_lossy().into_owned()
    }
}

// HTTP --------------------------------------------------------------------------------------

/// A daemon and an HTTP server in front of it.
struct Served {
    url: String,
    port: u16,
    token: String,
    token_file: PathBuf,
    endpoint: DaemonEndpoint,
    stop: Option<oneshot::Sender<()>>,
    running: tokio::task::JoinHandle<anyhow::Result<()>>,
    http: reqwest::Client,
    _data: tempfile::TempDir,
}

async fn served(tune: impl FnOnce(&mut HttpOptions)) -> Served {
    served_with(&config(false), tune).await
}

async fn served_with(config: &str, tune: impl FnOnce(&mut HttpOptions)) -> Served {
    let data = tempfile::tempdir().unwrap();
    let endpoint = start_daemon(daemon_with(config, data.path()), data.path(), true).await;
    let target = endpoint.clone();
    let connect: Reconnect = Arc::new(move || {
        let target = target.clone();
        Box::pin(async move {
            Client::connect_via(&target, me(), Route::Socket)
                .await
                .map_err(|error| error.to_string())
        })
    });
    let mut options = HttpOptions::new(0, data.path().join("tokens"));
    tune(&mut options);
    let server = http::bind(options).await.unwrap();
    let address = server.address();
    let port = address.port();
    let token_file = server.token_file().to_path_buf();
    let token = std::fs::read_to_string(&token_file).unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let running = tokio::spawn(server.run(connect, async move {
        let _ = stopped.await;
    }));
    Served {
        url: format!("http://{address}/mcp"),
        port,
        token,
        token_file,
        endpoint,
        stop: Some(stop),
        running,
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        _data: data,
    }
}

/// A reply: its status, session id and body.
struct Answer {
    status: u16,
    session: Option<String>,
    content_type: String,
    body: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

async fn answered(request: reqwest::RequestBuilder) -> Answer {
    let response = tokio::time::timeout(Duration::from_secs(60), request.send())
        .await
        .expect("a reply within 60 s")
        .unwrap();
    let header = |name: &str| {
        response
            .headers()
            .get(name)
            .map(|value| value.to_str().unwrap().to_owned())
    };
    let session = header("mcp-session-id");
    let content_type = header("content-type").unwrap_or_default();
    Answer {
        status: response.status().as_u16(),
        session,
        content_type,
        body: response.text().await.unwrap(),
    }
}

impl Served {
    fn post(&self, session: Option<&str>, body: String) -> reqwest::RequestBuilder {
        let mut request = self
            .http
            .post(&self.url)
            .header("authorization", format!("Bearer {}", self.token))
            .header("accept", "application/json, text/event-stream")
            .header("content-type", "application/json")
            .body(body);
        if let Some(session) = session {
            request = request.header("mcp-session-id", session);
        }
        request
    }

    async fn initialize(&self, client: &str) -> Answer {
        let message = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": client, "version": "0"}}});
        answered(self.post(None, message.to_string())).await
    }

    async fn open(&self) -> String {
        let answer = self.initialize("test").await;
        assert_eq!(answer.status, 200, "{}", answer.body);
        assert_eq!(answer.json()["result"]["serverInfo"]["name"], "imperium");
        answer.session.expect("a session id")
    }

    async fn ping(&self, session: &str) -> u16 {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
        answered(self.post(Some(session), message.to_string()))
            .await
            .status
    }

    async fn delete(&self, session: &str) -> u16 {
        let request = self
            .http
            .delete(&self.url)
            .header("authorization", format!("Bearer {}", self.token))
            .header("mcp-session-id", session);
        answered(request).await.status
    }

    /// A tool call: whether it failed, and its result's text.
    async fn tool(&self, session: &str, name: &str, arguments: Value) -> (bool, String) {
        let message = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let reply = answered(self.post(Some(session), message.to_string()))
            .await
            .json();
        (
            reply["result"]["isError"].as_bool().unwrap(),
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    }

    async fn stop(&mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(30), &mut self.running)
            .await
            .expect("the server stops")
            .unwrap()
            .unwrap();
    }

    async fn temporary_environments(&self) -> usize {
        let mut user = Client::connect(&self.endpoint, me()).await.unwrap();
        let listed = user
            .call_value("environments.list", json!({}))
            .await
            .unwrap();
        listed["environments"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|env| env["temporary"] == true)
            .count()
    }

    async fn no_temporary_environment_stays(&self) {
        for _ in 0..200 {
            if self.temporary_environments().await == 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("a temporary environment stayed");
    }

    /// Opens a session and starts an idle task in a temporary environment.
    async fn open_with_a_task(&self, project: &tempfile::TempDir) -> String {
        let session = self.open().await;
        let (failed, text) = self
            .tool(
                &session,
                "start_session",
                json!({"project_dir": project.path()}),
            )
            .await;
        assert!(!failed, "{text}");
        assert_eq!(self.temporary_environments().await, 1);
        session
    }

    /// Sends a request that must be refused with `status` before its body is read: the body is
    /// no JSON, which would get 400 once parsed.
    async fn refused_unread(&self, request: reqwest::RequestBuilder, status: u16) {
        let answer = answered(request.body("this is not JSON")).await;
        assert_eq!(answer.status, status, "{}", answer.body);
        assert!(!answer.body.contains("parse error"), "{}", answer.body);
    }
}

#[tokio::test]
async fn http_listens_on_127_0_0_1_only() {
    let tokens = tempfile::tempdir().unwrap();
    let server = http::bind(HttpOptions::new(0, tokens.path().to_path_buf()))
        .await
        .unwrap();
    assert_eq!(server.address().ip(), Ipv4Addr::LOCALHOST);
}

#[tokio::test]
async fn http_writes_its_token_into_the_hidden_folder() {
    let home = tempfile::tempdir().unwrap();
    let paths = imperium_config::Paths::under(home.path());
    let server = http::bind(HttpOptions::for_paths(0, &paths)).await.unwrap();
    assert_eq!(
        server.token_file().parent(),
        Some(paths.data_dir().join("mcp-http").as_path())
    );
}

#[tokio::test]
async fn http_refuses_a_request_without_the_token_before_parsing_it() {
    let served = served(|_| {}).await;
    served
        .refused_unread(served.http.post(&served.url), 401)
        .await;
    // With the token, the same body reaches the parser.
    let parsed = answered(served.post(None, "this is not JSON".into())).await;
    assert_eq!(parsed.status, 400);
    assert!(parsed.body.contains("parse error"), "{}", parsed.body);
}

#[tokio::test]
async fn http_refuses_a_wrong_token_before_parsing() {
    let served = served(|_| {}).await;
    let mut wrong = served.token.clone();
    let last = wrong.pop().unwrap();
    wrong.push(if last == '0' { '1' } else { '0' });
    let request = served
        .http
        .post(&served.url)
        .header("authorization", format!("Bearer {wrong}"));
    served.refused_unread(request, 401).await;
}

#[tokio::test]
async fn http_refuses_a_foreign_host_before_parsing() {
    let served = served(|_| {}).await;
    for host in [
        format!("evil.example:{}", served.port),
        "127.0.0.1:1".to_owned(),
        "127.0.0.1".to_owned(),
    ] {
        let request = served
            .http
            .post(&served.url)
            .header("authorization", format!("Bearer {}", served.token))
            .header("host", host);
        served.refused_unread(request, 403).await;
    }
    let by_name = served
        .post(None, "x".into())
        .header("host", format!("localhost:{}", served.port));
    assert_eq!(answered(by_name).await.status, 400);
}

#[tokio::test]
async fn http_refuses_an_origin_that_is_not_loopback_before_parsing() {
    let served = served(|_| {}).await;
    for origin in [
        "https://evil.example",
        "null",
        "http://127.0.0.1.evil.example",
        "http://localhost@evil.example",
    ] {
        let request = served
            .http
            .post(&served.url)
            .header("authorization", format!("Bearer {}", served.token))
            .header("origin", origin);
        served.refused_unread(request, 403).await;
    }
    for origin in [
        "http://localhost:5173",
        "http://127.0.0.1",
        "http://[::1]:80",
    ] {
        let request = served.post(None, "x".into()).header("origin", origin);
        assert_eq!(answered(request).await.status, 400, "{origin}");
    }
}

#[tokio::test]
async fn http_writes_a_new_token_for_each_start_that_only_the_user_reads() {
    let mut first = served(|_| {}).await;
    let second = served(|_| {}).await;
    assert_eq!(first.token.len(), 64);
    assert!(first.token.chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(first.token, second.token);
    assert!(
        !first
            .token_file
            .to_string_lossy()
            .contains(first.token.as_str())
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&first.token_file)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    first.stop().await;
    assert!(!first.token_file.exists());
}

#[tokio::test]
async fn http_refuses_a_body_over_the_stdio_line_limit() {
    let served = served(|_| {}).await;
    let body = " ".repeat(4 * 1024 * 1024 + 1);
    let answer = answered(served.post(None, body)).await;
    assert_eq!(answer.status, 413, "{}", answer.body);
}

#[tokio::test]
async fn http_sessions_are_separate_and_delete_ends_only_its_own() {
    let served = served(|_| {}).await;
    let project = tempfile::tempdir().unwrap();
    let first = served.open().await;
    let second = served.open().await;
    assert_ne!(first, second);

    let (failed, text) = served
        .tool(
            &first,
            "start_session",
            json!({"project_dir": project.path()}),
        )
        .await;
    assert!(!failed, "{text}");
    let started: Value = serde_json::from_str(&text).unwrap();
    let task = json!({"session_id": started["session_id"]});
    let (failed, text) = served.tool(&first, "get_session", task.clone()).await;
    assert!(!failed, "{text}");
    let (failed, text) = served.tool(&second, "get_session", task).await;
    assert!(failed, "the other client's task was read: {text}");

    assert_eq!(served.ping("0123456789abcdef").await, 404);
    assert_eq!(served.delete("0123456789abcdef").await, 404);
    assert_eq!(served.delete(&first).await, 200);
    assert_eq!(served.ping(&first).await, 404);
    assert_eq!(served.ping(&second).await, 200);
}

#[tokio::test]
async fn http_refuses_a_thirty_third_session_until_one_ends() {
    let served = served(|_| {}).await;
    let mut sessions = Vec::new();
    for _ in 0..32 {
        sessions.push(served.open().await);
    }
    let refused = served.initialize("test").await;
    assert_eq!(refused.status, 503, "{}", refused.body);
    assert!(refused.session.is_none());
    assert_eq!(served.delete(&sessions[0]).await, 200);
    served.open().await;
}

#[tokio::test]
async fn http_delete_ends_the_tasks_of_its_session() {
    let served = served(|options| options.max_sessions = 1).await;
    let project = tempfile::tempdir().unwrap();
    let session = served.open_with_a_task(&project).await;
    assert_eq!(served.delete(&session).await, 200);
    served.no_temporary_environment_stays().await;
    served.open().await;
}

#[tokio::test]
async fn http_ends_an_idle_session_and_frees_its_place() {
    let served = served(|options| {
        options.max_sessions = 1;
        options.idle = Duration::from_secs(3);
    })
    .await;
    let project = tempfile::tempdir().unwrap();
    let session = served.open_with_a_task(&project).await;
    // No request from here on: the client has vanished.
    served.no_temporary_environment_stays().await;
    assert_eq!(served.ping(&session).await, 404);
    served.open().await;
}

#[tokio::test]
async fn http_a_stop_of_the_server_ends_every_session() {
    let mut served = served(|_| {}).await;
    let project = tempfile::tempdir().unwrap();
    served.open_with_a_task(&project).await;
    served.stop().await;
    served.no_temporary_environment_stays().await;
}

#[tokio::test]
async fn http_gives_an_imperium_client_no_session() {
    let served = served(|options| options.max_sessions = 1).await;
    let own = served.initialize("imperium").await;
    assert_eq!(own.status, 200, "{}", own.body);
    assert_eq!(own.json()["result"]["serverInfo"]["name"], "imperium");
    assert!(own.session.is_none());
    served.open().await;
}

/// A model that answers every request with one streamed reply, after a pause that lets the
/// caller start following the turn.
async fn slow_model() -> String {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(|| async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let chunk = json!({"choices": [{"delta": {"content": "Streamed reply."}}]});
            (
                [("content-type", "text/event-stream")],
                format!("data: {chunk}\n\ndata: [DONE]\n\n"),
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

#[tokio::test]
async fn http_tool_calls_return_what_stdio_returns_and_stream_progress() {
    let config = config(false).replace("http://127.0.0.1:9/v1", &slow_model().await);
    let served = served_with(&config, |_| {}).await;
    let session = served.open().await;

    let mut stdio = Mcp::start(&served.endpoint, Route::Socket).await;
    let over_stdio = stdio.ok("list_environments", json!({})).await;
    let (failed, text) = served.tool(&session, "list_environments", json!({})).await;
    assert!(!failed, "{text}");
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), over_stdio);

    let project = tempfile::tempdir().unwrap();
    let (failed, text) = served
        .tool(
            &session,
            "start_session",
            json!({"project_dir": project.path()}),
        )
        .await;
    assert!(!failed, "{text}");
    let started: Value = serde_json::from_str(&text).unwrap();
    let message = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call",
        "params": {"name": "send_message",
                   "arguments": {"session_id": started["session_id"], "text": "Say something.",
                                 "wait_timeout_s": 30},
                   "_meta": {"progressToken": "p1"}}});
    let answer = answered(served.post(Some(&session), message.to_string())).await;
    assert!(
        answer.content_type.starts_with("text/event-stream"),
        "{}: {}",
        answer.content_type,
        answer.body
    );
    let events: Vec<Value> = answer
        .body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| serde_json::from_str(data.trim_start()).unwrap())
        .collect();
    let (reply, progress) = events.split_last().unwrap();
    assert_eq!(reply["id"], 7, "{reply}");
    assert_eq!(reply["result"]["isError"], false, "{reply}");
    assert!(!progress.is_empty(), "{}", answer.body);
    for notification in progress {
        assert_eq!(notification["method"], "notifications/progress");
        assert_eq!(notification["params"]["progressToken"], "p1");
    }
}

/// Set in the process that runs one test of this binary alone, standing in for the user.
const AS_THE_USER: &str = "IMPERIUM_TEST_AS_THE_USER";

#[tokio::test]
async fn http_delete_closes_the_bridge_of_its_session() {
    // The bridge's tool call is the user's alone (`tool.run`), and this test process may run
    // under an agent. The stand-in holds for a whole process and the other tests here need the
    // gate, so this one runs again alone.
    if std::env::var_os(AS_THE_USER).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "http_delete_closes_the_bridge_of_its_session"])
            .env(AS_THE_USER, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        assert!(stdout.contains("1 passed"), "{stdout}{stderr}");
        return;
    }
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("notes.txt"), "second line\n").unwrap();
    let options = BridgeOptions {
        project_dir: Some(project.path().to_string_lossy().into_owned()),
        approval_timeout: Duration::ZERO,
        ..BridgeOptions::default()
    };
    let served = served(|http| http.bridge = Some(options)).await;
    let session = served.open().await;

    let listing = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let listed = answered(served.post(Some(&session), listing.to_string()))
        .await
        .json();
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"imperium_read_file"), "{names:?}");
    assert!(!names.contains(&"start_session"), "{names:?}");

    let (failed, text) = served
        .tool(&session, "imperium_read_file", json!({"path": "notes.txt"}))
        .await;
    assert!(!failed, "{text}");
    assert!(text.contains("second line"), "{text}");

    // The call ran in a session this server made. Nothing but the bridge's close archives it:
    // it is not released when its connection goes.
    let mut user = Client::connect(&served.endpoint, me()).await.unwrap();
    let before = user.call_value("session.list", json!({})).await.unwrap();
    let before = before["sessions"].as_array().unwrap();
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0]["archived"], false, "{before:?}");

    assert_eq!(served.delete(&session).await, 200);
    // `DELETE` answers once the session has ended.
    let after = user.call_value("session.list", json!({})).await.unwrap();
    let after = after["sessions"].as_array().unwrap();
    assert_eq!(after.len(), 1, "{after:?}");
    assert_eq!(after[0]["session_id"], before[0]["session_id"]);
    assert_eq!(after[0]["archived"], true, "{after:?}");
}
