//! Phase 11 exit criterion: a paired phone approves a queued action. The phone app is served,
//! pairing exchanges a one-time code for a token, and the phone's connection is limited to its
//! scopes. Also the interim transport rules: the listener binds
//! loopback only unless the network is allowed, guessing pairing codes is cut short, the
//! daemon never sends a device token back, and a session followed twice sends each event once.

use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use imperium_protocol::PROTOCOL_VERSION;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

async fn send<S>(socket: &mut WebSocketStream<S>, id: u64, method: &str, params: Value)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// The next message that is either the response to `id` or a notification named `method`.
async fn next<S>(socket: &mut WebSocketStream<S>, id: Option<u64>, method: Option<&str>) -> Value
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("a message within 10 s")
            .unwrap()
            .unwrap();
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if id.is_some_and(|id| value["id"] == id) || method.is_some_and(|m| value["method"] == m) {
            return value;
        }
    }
}

/// Sends `session.subscribe` and returns its reply.
async fn subscribe<S>(socket: &mut WebSocketStream<S>, id: u64, params: Value) -> Value
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    send(socket, id, "session.subscribe", params).await;
    next(socket, Some(id), None).await
}

#[tokio::test]
async fn a_paired_phone_approves_a_queued_action() {
    let home = tempfile::tempdir().unwrap();
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[phone]\nbind = \"127.0.0.1:0\"".parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let daemon =
        imperium_core::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let address = daemon.start_phone().await.unwrap().unwrap();
    let base = format!("http://{address}");

    // The phone app is served.
    let page = reqwest::get(format!("{base}/"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("imperium.phone.token"));

    // Pairing: a wrong code is refused, the right one gives a token once.
    let http = reqwest::Client::new();
    let wrong = http
        .post(format!("{base}/pair"))
        .header("Origin", base.to_string())
        .json(&json!({"code": "12345678", "name": "Phone"}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 403);
    let code = daemon.devices().new_code().code;
    let paired: Value = http
        .post(format!("{base}/pair"))
        .header("Origin", base.to_string())
        .json(&json!({"code": code, "name": "Pixel 9"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap().to_string();
    assert_eq!(daemon.devices().list()[0].name, "Pixel 9");

    // An unpaired token cannot connect.
    let mut bad = format!("ws://{address}/rpc").into_client_request().unwrap();
    bad.headers_mut()
        .insert("Authorization", "Bearer nope".parse().unwrap());
    assert!(tokio_tungstenite::connect_async(bad).await.is_err());

    let mut request = format!("ws://{address}/rpc").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut phone, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());

    // A phone paired with the default scopes (read, approve) cannot start sessions.
    send(&mut phone, 2, "session.create", json!({"project_dir": "."})).await;
    let refused = next(&mut phone, Some(2), None).await;
    assert_eq!(refused["error"]["code"], -32005, "{refused}");

    // Phones read a pull request's status (here: none is bound) but cannot bind or unbind.
    send(
        &mut phone,
        20,
        "pull_requests.status",
        json!({"session_id": "s"}),
    )
    .await;
    let status = next(&mut phone, Some(20), None).await;
    assert_ne!(status["error"]["code"], -32005, "{status}");
    // A phone cannot bind, unbind, ask for an auto-merge challenge, turn auto-merge on or off, or change what a pull request wakes.
    for (id, method) in [
        (21, "pull_requests.bind"),
        (22, "pull_requests.unbind"),
        (23, "pull_requests.auto_merge_challenge"),
        (24, "pull_requests.set_auto_merge"),
        (25, "pull_requests.set_monitor"),
    ] {
        send(
            &mut phone,
            id,
            method,
            json!({"session_id": "s", "url": "u", "head_sha": "h", "merge_method": "squash",
                   "enabled": false}),
        )
        .await;
        let refused = next(&mut phone, Some(id), None).await;
        assert_eq!(refused["error"]["code"], -32005, "{method}: {refused}");
    }

    // Unattended work queues an approval; the phone hears about it and approves it.
    let answer =
        daemon
            .approvals()
            .request(&daemon, "push", "Push the fix for owner/repo#7".into());
    let requested = next(&mut phone, None, Some("approval.requested")).await;
    let id = requested["params"]["id"].as_u64().unwrap();
    send(
        &mut phone,
        3,
        "approvals.respond",
        json!({"id": id, "approve": true}),
    )
    .await;
    assert_eq!(
        next(&mut phone, Some(3), None).await["result"]["found"],
        true
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), answer)
            .await
            .unwrap()
            .unwrap()
    );

    // Revoked phones cannot reconnect.
    let device = daemon.devices().list()[0].id.clone();
    assert!(daemon.devices().revoke(&device).unwrap());
    let mut again = format!("ws://{address}/rpc").into_client_request().unwrap();
    again
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    assert!(tokio_tungstenite::connect_async(again).await.is_err());
}

/// Pairs a phone called `name` with the listener at `address` and connects it; its device id and
/// its connection, past the handshake.
async fn connected_phone(
    daemon: &imperium_core::DaemonState,
    address: std::net::SocketAddr,
    name: &str,
) -> (
    String,
    WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
) {
    let code = daemon.devices().new_code().code;
    let paired: Value = reqwest::Client::new()
        .post(format!("http://{address}/pair"))
        .header("Origin", format!("http://{address}"))
        .json(&json!({"code": code, "name": name}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap();
    let mut request = format!("ws://{address}/rpc").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut phone, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    (paired["device_id"].as_str().unwrap().to_string(), phone)
}

/// Revoking a phone that is connected ends its connection, and no other phone's.
#[tokio::test]
async fn revoking_a_connected_phone_closes_its_connection() {
    let home = tempfile::tempdir().unwrap();
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[phone]\nbind = \"127.0.0.1:0\"".parse().unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let daemon =
        imperium_core::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let address = daemon.start_phone().await.unwrap().unwrap();
    let (lost, mut lost_phone) = connected_phone(&daemon, address, "Lost").await;
    let (_, mut kept_phone) = connected_phone(&daemon, address, "Kept").await;

    assert!(daemon.devices().revoke(&lost).unwrap());
    tokio::time::timeout(Duration::from_secs(10), async {
        // Whatever was already on its way may still arrive; then the connection is over.
        while let Some(Ok(message)) = lost_phone.next().await {
            if message.is_close() {
                break;
            }
        }
    })
    .await
    .expect("the computer closes the revoked phone's connection");

    send(&mut kept_phone, 2, "system.ping", json!({})).await;
    let pong = next(&mut kept_phone, Some(2), None).await;
    assert!(pong["error"].is_null(), "{pong}");
}

/// Terminal panes: a paired phone gets no terminal. Every `terminal.*` call is refused with
/// `-32005`, including on a session that has a terminal open, and nothing is opened.
#[tokio::test]
async fn a_paired_phone_cannot_open_or_type_into_a_terminal() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[phone]\nbind = \"127.0.0.1:0\"\n[models]\ndefault = \"fake:m\"\n\
             [endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let daemon =
        imperium_core::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let (session, _) = daemon
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let session = session.id().to_string();
    let address = daemon.start_phone().await.unwrap().unwrap();
    let code = daemon.devices().new_code().code;
    let paired: Value = reqwest::Client::new()
        .post(format!("http://{address}/pair"))
        .header("Origin", format!("http://{address}"))
        .json(&json!({"code": code, "name": "Phone"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap().to_string();
    let mut request = format!("ws://{address}/rpc").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut phone, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    // Every terminal method the protocol defines (the table the router is checked against), and
    // a name it does not.
    let mut calls: Vec<&str> = include_str!("../../../imperium-protocol/snapshots/methods.txt")
        .lines()
        .filter_map(|line| line.strip_prefix("method "))
        .filter(|name| name.contains("terminal"))
        .collect();
    assert!(calls.len() >= 7, "{calls:?}");
    calls.push("terminal.create");
    for (id, method) in (2..).zip(calls) {
        send(
            &mut phone,
            id,
            method,
            json!({"session_id": session, "terminal_id": "t", "cols": 80, "rows": 24,
                   "data": "ZWNobyBoaQo="}),
        )
        .await;
        let refused = next(&mut phone, Some(id), None).await;
        assert_eq!(refused["error"]["code"], -32005, "{method}: {refused}");
    }
    assert!(daemon.terminals().ids().is_empty());
}

/// File panes: a paired phone gets no file pane. Every `files.*` call is refused with `-32005`,
/// and no file is read. Nor does it get a session bundle (`session.bundle*`).
#[tokio::test]
async fn a_paired_phone_cannot_list_or_read_files() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("secret.txt"), "secret").unwrap();
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[phone]
bind = \"127.0.0.1:0\"
[models]
default = \"fake:m\"
             [endpoints.fake]
base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let daemon =
        imperium_core::DaemonState::new(imperium_config::Paths::under(home.path()), settings, None);
    let (session, _) = daemon
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let session = session.id().to_string();
    let address = daemon.start_phone().await.unwrap().unwrap();
    let code = daemon.devices().new_code().code;
    let paired: Value = reqwest::Client::new()
        .post(format!("http://{address}/pair"))
        .header("Origin", format!("http://{address}"))
        .json(&json!({"code": code, "name": "Phone"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap().to_string();
    let mut request = format!("ws://{address}/rpc").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut phone, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    let mut calls: Vec<&str> = include_str!("../../../imperium-protocol/snapshots/methods.txt")
        .lines()
        .filter_map(|line| line.strip_prefix("method "))
        .filter(|name| name.starts_with("files.") || name.starts_with("session.bundle"))
        .collect();
    assert!(calls.len() >= 2, "{calls:?}");
    for name in [
        "files.stat",
        "files.baseline",
        "session.bundle",
        "session.bundle_read",
        "session.bundle_remove",
    ] {
        assert!(
            calls.contains(&name),
            "{name} is not in the protocol: {calls:?}"
        );
    }
    // Asked whether or not the snapshot lists it yet.
    if !calls.contains(&"files.write") {
        calls.push("files.write");
    }
    for (id, method) in (2..).zip(calls) {
        send(
            &mut phone,
            id,
            method,
            json!({"session_id": session, "root": 0, "path": "secret.txt"}),
        )
        .await;
        let refused = next(&mut phone, Some(id), None).await;
        assert_eq!(refused["error"]["code"], -32005, "{method}: {refused}");
    }
    // A save complete in every field is refused too, and makes nothing.
    send(
        &mut phone,
        1000,
        "files.write",
        json!({
            "session_id": session, "root": 0, "path": "made-by-phone.txt", "base": null,
            "create": true, "text": "x", "encoding": "utf8", "bom": false,
        }),
    )
    .await;
    let refused = next(&mut phone, Some(1000), None).await;
    assert_eq!(refused["error"]["code"], -32005, "{refused}");
    assert!(!project.path().join("made-by-phone.txt").exists());
}

/// Settings with the phone listener on `bind`, plus `extra` TOML.
fn settings(bind: &str, extra: &str) -> imperium_config::Settings {
    crate::common::config::settings(format!("[phone]\nbind = \"{bind}\"\n{extra}"))
}

/// The listener is unencrypted, so an address other computers can reach is refused unless
/// `phone.allow_lan` says otherwise, and nothing listens.
#[tokio::test]
async fn the_phone_listener_stays_on_loopback_unless_the_network_is_allowed() {
    let home = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings("0.0.0.0:0", ""),
        None,
    );
    let refused = daemon.start_phone().await.unwrap_err().to_string();
    assert!(refused.contains("phone.allow_lan"), "{refused}");
    assert!(daemon.phone_url().is_none());
}

/// Guessing a pairing code over HTTP: a few wrong codes withdraw it, so the right one no longer
/// pairs either.
#[tokio::test]
async fn guessing_pairing_codes_withdraws_them() {
    let home = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings("127.0.0.1:0", ""),
        None,
    );
    let address = daemon.start_phone().await.unwrap().unwrap();
    let code = daemon.devices().new_code().code;
    let guess = if code == "00000000" {
        "00000001"
    } else {
        "00000000"
    };
    let http = reqwest::Client::new();
    let mut last = String::new();
    for _ in 0..imperium_core::MAX_PAIR_FAILURES {
        let wrong = http
            .post(format!("http://{address}/pair"))
            .header("Origin", format!("http://{address}"))
            .json(&json!({"code": guess, "name": "Guesser"}))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong.status(), 403);
        last = wrong.text().await.unwrap();
    }
    assert!(last.contains("too many wrong codes"), "{last}");
    let late = http
        .post(format!("http://{address}/pair"))
        .header("Origin", format!("http://{address}"))
        .json(&json!({"code": code, "name": "Phone"}))
        .send()
        .await
        .unwrap();
    assert_eq!(late.status(), 403, "the guessed-at code was withdrawn");
    assert!(daemon.devices().list().is_empty());
}

/// A stream that keeps a copy of everything read from the other end.
struct Recording {
    inner: tokio::net::TcpStream,
    read: Arc<Mutex<Vec<u8>>>,
}

impl AsyncRead for Recording {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if polled.is_ready() {
            let fresh = buf.filled()[before..].to_vec();
            self.read.lock().unwrap().extend_from_slice(&fresh);
        }
        polled
    }
}

impl AsyncWrite for Recording {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Pairs a phone over HTTP; its device token.
async fn pair(daemon: &imperium_core::DaemonState, address: std::net::SocketAddr) -> String {
    let code = daemon.devices().new_code().code;
    let paired: Value = reqwest::Client::new()
        .post(format!("http://{address}/pair"))
        .header("Origin", format!("http://{address}"))
        .json(&json!({"code": code, "name": "Phone"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    paired["token"].as_str().unwrap().to_string()
}

/// Connects the way the phone app does (the token offered as a WebSocket subprotocol), keeping
/// every byte the daemon sends.
async fn connect_recorded(
    address: std::net::SocketAddr,
    token: &str,
) -> (WebSocketStream<Recording>, Arc<Mutex<Vec<u8>>>) {
    let read = Arc::new(Mutex::new(Vec::new()));
    let stream = Recording {
        inner: tokio::net::TcpStream::connect(address).await.unwrap(),
        read: Arc::clone(&read),
    };
    let mut request = format!("ws://{address}/rpc").into_client_request().unwrap();
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("imperium.v0, imperium.token.{token}")
            .parse()
            .unwrap(),
    );
    let (socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .unwrap();
    (socket, read)
}

/// The daemon never sends a device token back: not in the upgrade response (it picks the
/// `imperium.v0` subprotocol, not the token one), nor in the first frames of a session.
#[tokio::test]
async fn the_daemon_never_sends_a_device_token_back() {
    let home = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings("127.0.0.1:0", ""),
        None,
    );
    let address = daemon.start_phone().await.unwrap().unwrap();
    let token = pair(&daemon, address).await;
    let (mut phone, read) = connect_recorded(address, &token).await;
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    for (id, method) in [
        (2, "approvals.list"),
        (3, "session.list"),
        (4, "projects.list"),
    ] {
        send(&mut phone, id, method, json!({})).await;
        next(&mut phone, Some(id), None).await;
    }
    let read = read.lock().unwrap().clone();
    let text = String::from_utf8_lossy(&read);
    assert!(
        text.starts_with("HTTP/1.1 101"),
        "an upgrade response first"
    );
    assert!(
        text.to_ascii_lowercase()
            .contains("sec-websocket-protocol: imperium.v0"),
        "the daemon picks the protocol, not the token"
    );
    assert!(
        !text.contains(token.as_str()),
        "the device token came back from the daemon"
    );
}

/// Subscribing to a session again (to reread its history) returns the history but does not
/// start a second stream of its events: each event arrives once.
#[tokio::test]
async fn a_session_followed_twice_sends_each_event_once() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings(
            "127.0.0.1:0",
            "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\n\
             base_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false",
        ),
        None,
    );
    let (session, _) = daemon
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let address = daemon.start_phone().await.unwrap().unwrap();
    let token = pair(&daemon, address).await;
    let (mut phone, _) = connect_recorded(address, &token).await;
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    for request in 2..5 {
        send(
            &mut phone,
            request,
            "session.subscribe",
            json!({"session_id": id}),
        )
        .await;
        let subscribed = next(&mut phone, Some(request), None).await;
        assert!(subscribed["result"]["history"].is_array(), "{subscribed}");
    }
    session.notify(imperium_protocol::session::SessionEvent::BrowserControl { user: true });
    let mut seen = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while let Ok(Some(Ok(message))) = tokio::time::timeout_at(deadline, phone.next()).await {
        let Ok(text) = message.to_text() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        if value["method"] == "session.event"
            && value["params"]["session_id"] == id.as_str()
            && value["params"]["event"]["type"] == "browser_control"
        {
            seen += 1;
        }
    }
    assert_eq!(seen, 1, "each event is sent once per connection");
}

/// A reconnecting phone passes the count of events it holds as `after` and receives only the
/// newer ones; no cursor returns everything, a cursor past the end returns nothing.
#[tokio::test]
async fn subscribe_after_returns_only_newer_history() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings(
            "127.0.0.1:0",
            "[models]
default = \"fake:m\"
[endpoints.fake]
             base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false",
        ),
        None,
    );
    let (session, _) = daemon
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    let address = daemon.start_phone().await.unwrap().unwrap();
    let token = pair(&daemon, address).await;
    let (mut phone, _) = connect_recorded(address, &token).await;
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    let delta =
        |text: &str| imperium_protocol::session::SessionEvent::TextDelta { text: text.into() };
    for text in ["e0", "e1", "e2"] {
        session.notify(delta(text));
    }
    let mut request = 1;
    let mut rid = || {
        request += 1;
        request
    };
    let full = subscribe(&mut phone, rid(), json!({"session_id": id})).await;
    let full = texts(&full["result"]["history"]);
    assert_eq!(full, ["e0", "e1", "e2"], "the notified events, in order");
    let from_zero = subscribe(&mut phone, rid(), json!({"session_id": id, "after": 0})).await;
    assert_eq!(
        texts(&from_zero["result"]["history"]),
        full,
        "after 0 is everything"
    );
    let raw_all = subscribe(&mut phone, rid(), json!({"session_id": id})).await["result"]["history"]
        .as_array()
        .expect("history")
        .len() as u64;
    // The cursor counts every event, not only the text deltas: cut at the first of ours.
    let first = raw_all - 3;
    let after = subscribe(
        &mut phone,
        rid(),
        json!({"session_id": id, "after": first + 2}),
    )
    .await;
    assert_eq!(
        texts(&after["result"]["history"]),
        ["e2"],
        "after 2 of ours holds only the newest"
    );
    let past = subscribe(&mut phone, rid(), json!({"session_id": id, "after": 1000})).await;
    assert!(past["result"]["history"].as_array().unwrap().is_empty());
    // Reconnect holding everything so far, then a live event: it arrives once, and a second
    // reconnect from the same cursor sees exactly it (no gap, no duplicate at the boundary).
    let held = raw_all;
    let caught_up = subscribe(&mut phone, rid(), json!({"session_id": id, "after": held})).await;
    assert!(
        caught_up["result"]["history"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    session.notify(delta("e3"));
    let live = next(&mut phone, None, Some("session.event")).await;
    assert_eq!(live["params"]["event"]["text"], "e3", "{live}");
    let resumed = subscribe(&mut phone, rid(), json!({"session_id": id, "after": held})).await;
    assert_eq!(
        texts(&resumed["result"]["history"]),
        ["e3"],
        "the live event, once"
    );
    let next_cursor = held + 1;
    let tail = subscribe(
        &mut phone,
        rid(),
        json!({"session_id": id, "after": next_cursor}),
    )
    .await;
    assert!(
        tail["result"]["history"].as_array().unwrap().is_empty(),
        "no duplicate after it"
    );
}

/// The text of each `text_delta` in a subscribe reply's history, in order.
fn texts(history: &Value) -> Vec<String> {
    history
        .as_array()
        .expect("history")
        .iter()
        .filter(|item| item["event"]["type"] == "text_delta")
        .map(|item| item["event"]["text"].as_str().expect("text").to_string())
        .collect()
}

/// An archived session's history is cut at the cursor the same way, from its journal.
#[tokio::test]
async fn subscribe_after_cuts_an_archived_sessions_history() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings(
            "127.0.0.1:0",
            "[models]
default = \"fake:m\"
[endpoints.fake]
             base_url = \"http://127.0.0.1:9/v1\"
[workflow]
enabled = false",
        ),
        None,
    );
    let (session, _) = daemon
        .create_session(&project.path().display().to_string(), None)
        .unwrap();
    let id = session.id().to_string();
    for text in ["a0", "a1", "a2"] {
        session.notify(imperium_protocol::session::SessionEvent::TextDelta { text: text.into() });
    }
    drop(session);
    daemon.archive(&id).unwrap();
    let address = daemon.start_phone().await.unwrap().unwrap();
    let token = pair(&daemon, address).await;
    let (mut phone, _) = connect_recorded(address, &token).await;
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    send(
        &mut phone,
        2,
        "session.subscribe",
        json!({"session_id": id}),
    )
    .await;
    let full = next(&mut phone, Some(2), None).await;
    assert_eq!(
        texts(&full["result"]["history"]),
        ["a0", "a1", "a2"],
        "{full}"
    );
    let held = full["result"]["history"].as_array().unwrap().len() as u64;
    send(
        &mut phone,
        3,
        "session.subscribe",
        json!({"session_id": id, "after": held - 2}),
    )
    .await;
    let cut = next(&mut phone, Some(3), None).await;
    assert_eq!(texts(&cut["result"]["history"]), ["a1", "a2"], "{cut}");
    send(
        &mut phone,
        4,
        "session.subscribe",
        json!({"session_id": id, "after": held}),
    )
    .await;
    let none = next(&mut phone, Some(4), None).await;
    assert!(
        none["result"]["history"].as_array().unwrap().is_empty(),
        "{none}"
    );
}

/// Sends `POST /pair` with the given `Host` over a raw connection; the status line's code.
async fn pair_with_host(address: std::net::SocketAddr, host: &str, code: &str) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let body = json!({"code": code, "name": "Phone"}).to_string();
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let request = format!(
        "POST /pair HTTP/1.1\r\nHost: {host}\r\nOrigin: http://{host}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    let response = String::from_utf8_lossy(&response);
    response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_else(|| panic!("no status line in {response:?}"))
}

/// `POST /pair` is for the browser page: without an `Origin` naming the `Host` it is refused, and
/// the refusal does not count against the code.
#[tokio::test]
async fn pairing_by_code_needs_the_pages_origin() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let home = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings("127.0.0.1:0", ""),
        None,
    );
    let address = daemon.start_phone().await.unwrap().unwrap();
    let code = daemon.devices().new_code().code;
    let body = json!({"code": code, "name": "Phone"}).to_string();
    for origin in [
        "",
        "Origin: http://attacker.example\r\n",
        "Origin: null\r\n",
    ] {
        for _ in 0..imperium_core::MAX_PAIR_FAILURES {
            let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
            let request = format!(
                "POST /pair HTTP/1.1\r\nHost: 127.0.0.1\r\n{origin}Content-Type: \
                 application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).await.unwrap();
            assert!(response.starts_with(b"HTTP/1.1 403"), "{origin:?}");
        }
    }
    assert!(daemon.devices().list().is_empty());
    assert_eq!(pair_with_host(address, "127.0.0.1", &code).await, 200);
}

/// DNS rebinding: a page that points its own domain at the listener sends that domain as the
/// `Host`. Pairing and device connections answer only to IP addresses, localhost and Tailscale
/// names, and a refused request does not count as a wrong code.
#[tokio::test]
async fn a_rebound_host_is_not_answered() {
    let home = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings("127.0.0.1:0", ""),
        None,
    );
    let address = daemon.start_phone().await.unwrap().unwrap();
    let code = daemon.devices().new_code().code;
    for _ in 0..imperium_core::MAX_PAIR_FAILURES {
        assert_eq!(
            pair_with_host(address, "attacker.example", "00000000").await,
            421
        );
    }
    assert_eq!(
        pair_with_host(address, "attacker.example", &code).await,
        421,
        "the right code from a rebound page is refused too"
    );
    // The refusals withdrew nothing: the code still pairs from a phone's Host.
    assert_eq!(
        pair_with_host(address, "laptop.tail1234.ts.net", &code).await,
        200
    );
    assert_eq!(daemon.devices().list().len(), 1);

    // A device connection from a rebound Host is refused before the token is even looked at.
    let code = daemon.devices().new_code().code;
    let paired: Value = reqwest::Client::new()
        .post(format!("http://{address}/pair"))
        .header("Origin", format!("http://{address}"))
        .json(&json!({"code": code, "name": "Phone"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap();
    let mut request = format!("ws://{address}/rpc").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Host", "attacker.example".parse().unwrap());
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    assert!(tokio_tungstenite::connect_async(request).await.is_err());
}

/// A stream that keeps every byte that crosses it, in both directions.
struct Tap {
    inner: tokio::net::TcpStream,
    wire: Arc<Mutex<Vec<u8>>>,
}

impl AsyncRead for Tap {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        if polled.is_ready() {
            let fresh = buf.filled()[before..].to_vec();
            self.wire.lock().unwrap().extend_from_slice(&fresh);
        }
        polled
    }
}

impl AsyncWrite for Tap {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let polled = Pin::new(&mut self.inner).poll_write(cx, data);
        if let Poll::Ready(Ok(written)) = &polled {
            self.wire
                .lock()
                .unwrap()
                .extend_from_slice(&data[..*written]);
        }
        polled
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// A daemon whose phone listener serves TLS (`phone.allow_lan`), on the loopback address so the
/// test can reach it.
async fn tls_daemon(
    home: &std::path::Path,
) -> (
    Arc<imperium_core::DaemonState>,
    std::net::SocketAddr,
    String,
) {
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home),
        settings("127.0.0.1:0", "allow_lan = true"),
        None,
    );
    let address = daemon.start_phone().await.unwrap().unwrap();
    let fingerprint = daemon
        .phone_fingerprint()
        .expect("a TLS listener has a fingerprint");
    (daemon, address, fingerprint)
}

/// With `allow_lan` the listener serves HTTPS and WSS only. A client that pins the certificate's
/// fingerprint pairs and connects, and the token appears nowhere in the ciphertext on the wire.
#[tokio::test]
async fn a_tls_client_pinning_the_fingerprint_pairs_and_connects() {
    let home = tempfile::tempdir().unwrap();
    let (daemon, address, fingerprint) = tls_daemon(home.path()).await;
    assert_eq!(daemon.phone_url().unwrap(), format!("https://{address}/"));
    let pinned = imperium_core::tls_listener::pinned_client_config(&fingerprint);

    // Pairing over HTTPS.
    let http = reqwest::Client::builder()
        .tls_backend_preconfigured((*pinned).clone())
        .build()
        .unwrap();
    let page = http
        .get(format!("https://{address}/"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("imperium.phone.token"));
    let code = daemon.devices().new_code().code;
    let paired: Value = http
        .post(format!("https://{address}/pair"))
        .header("Origin", format!("https://{address}"))
        .json(&json!({"code": code, "name": "Phone"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let token = paired["token"].as_str().unwrap().to_string();

    // A WSS connection, with every byte on the wire (under the TLS, both ways) kept.
    let wire = Arc::new(Mutex::new(Vec::new()));
    let tcp = Tap {
        inner: tokio::net::TcpStream::connect(address).await.unwrap(),
        wire: Arc::clone(&wire),
    };
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    let tls = tokio_rustls::TlsConnector::from(pinned)
        .connect(name, tcp)
        .await
        .unwrap();
    let mut request = format!("wss://{address}/rpc")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("imperium.v0, imperium.token.{token}")
            .parse()
            .unwrap(),
    );
    let (mut phone, _) = tokio_tungstenite::client_async(request, tls).await.unwrap();
    send(
        &mut phone,
        1,
        "system.handshake",
        json!({"client": {"name": "phone", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(next(&mut phone, Some(1), None).await["result"].is_object());
    send(&mut phone, 2, "session.list", json!({})).await;
    assert!(next(&mut phone, Some(2), None).await["result"].is_object());
    let wire = wire.lock().unwrap().clone();
    assert!(wire.len() > 100);
    let text = String::from_utf8_lossy(&wire);
    assert!(
        !text.contains(token.as_str()),
        "the token crossed in the clear"
    );
    assert!(
        !text.contains("HTTP/1.1"),
        "an HTTP response crossed in the clear"
    );
    assert!(
        !text.contains("imperium.v0"),
        "a protocol name crossed in the clear"
    );
}

/// A plain-HTTP request to a listener that serves TLS is not answered, and a client that expects
/// another certificate is refused.
#[tokio::test]
async fn plain_http_to_a_network_bind_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (_daemon, address, _fingerprint) = tls_daemon(home.path()).await;
    let refused = reqwest::get(format!("http://{address}/")).await;
    assert!(refused.is_err(), "plain HTTP was answered: {refused:?}");

    // The same bytes, by hand: nothing that looks like an HTTP answer comes back.
    let mut tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    tokio::io::AsyncWriteExt::write_all(
        &mut tcp,
        b"POST /pair HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await
    .unwrap();
    let mut reply = Vec::new();
    let _ = tokio::io::AsyncReadExt::read_to_end(&mut tcp, &mut reply).await;
    assert!(
        !String::from_utf8_lossy(&reply).starts_with("HTTP/"),
        "{reply:?}"
    );

    // Not the certificate the user compared.
    let other = imperium_core::tls_listener::pinned_client_config(&"00:".repeat(32));
    let wrong = reqwest::Client::builder()
        .tls_backend_preconfigured((*other).clone())
        .build()
        .unwrap()
        .get(format!("https://{address}/"))
        .send()
        .await;
    assert!(wrong.is_err());
}

/// The certificate is kept across restarts and can be replaced; its key sits under the data
/// folder.
#[tokio::test]
async fn the_certificate_survives_a_restart_and_can_be_replaced() {
    let home = tempfile::tempdir().unwrap();
    let (daemon, _address, first) = tls_daemon(home.path()).await;
    let paths = imperium_config::Paths::under(home.path());
    assert!(paths.data_dir().join("phone-tls").join("key.pem").exists());
    let second = daemon.regenerate_phone_certificate().unwrap().unwrap();
    assert_ne!(first, second);
    assert_eq!(daemon.phone_fingerprint().unwrap(), second);
    drop(daemon);
    let (_again, _address, third) = tls_daemon(home.path()).await;
    assert_eq!(third, second, "the new certificate is the one kept");
}

/// `phone.pair` as the user's own process, with `new_certificate` when asked.
async fn pair_over_rpc(daemon: &Arc<imperium_core::DaemonState>, new_certificate: bool) -> Value {
    use imperium_protocol::jsonrpc::Outcome;
    let mut connection =
        imperium_core::Connection::new(Arc::clone(daemon)).as_desktop_app_for_tests();
    let mut answer = |id: u64, method: &str, params: Value| {
        let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let handled = connection.handle_text(&frame.to_string());
        (handled.response, handled.deferred)
    };
    let handshake = json!({"client": {"name": "test", "version": "0"},
                           "protocol": PROTOCOL_VERSION});
    let response = match answer(1, "system.handshake", handshake) {
        (Some(response), _) => response,
        (None, Some(deferred)) => deferred.await,
        (None, None) => panic!("no reply"),
    };
    assert!(matches!(response.outcome, Outcome::Result(_)));
    let params = if new_certificate {
        json!({"new_certificate": true})
    } else {
        json!({})
    };
    let response = match answer(2, "phone.pair", params) {
        (Some(response), _) => response,
        (None, Some(deferred)) => deferred.await,
        (None, None) => panic!("no reply"),
    };
    match response.outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{error:?}"),
    }
}

/// SHA-256 as lowercase hex.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The certificate the listener at `address` serves, read from a handshake.
async fn served_certificate(address: std::net::SocketAddr, fingerprint: &str) -> Vec<u8> {
    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    let stream = tokio_rustls::TlsConnector::from(
        imperium_core::tls_listener::pinned_client_config(fingerprint),
    )
    .connect(name, tcp)
    .await
    .unwrap();
    stream.get_ref().1.peer_certificates().unwrap()[0].to_vec()
}

/// The SHA-256 of the SubjectPublicKeyInfo of the key on disk, encoded by rcgen from the key
/// alone (not read out of a certificate).
fn spki_of_key_on_disk(home: &std::path::Path) -> String {
    use rcgen::PublicKeyData;
    let paths = imperium_config::Paths::under(home);
    let pem = std::fs::read_to_string(paths.data_dir().join("phone-tls").join("key.pem")).unwrap();
    sha256_hex(
        &rcgen::KeyPair::from_pem(&pem)
            .unwrap()
            .subject_public_key_info(),
    )
}

/// `phone.pair` returns the SHA-256 of the served certificate's SubjectPublicKeyInfo, normalised
/// (lowercase hex, no colons). It survives a restart and a damaged certificate file, and only
/// `new_certificate` changes it.
#[tokio::test]
async fn phone_pair_returns_the_spki_hash_a_phone_pins() {
    let home = tempfile::tempdir().unwrap();
    let (daemon, address, fingerprint) = tls_daemon(home.path()).await;
    let paired = pair_over_rpc(&daemon, false).await;
    let spki = paired["spki_sha256"].as_str().unwrap().to_string();
    assert_eq!(spki.len(), 64);
    assert!(
        spki.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_eq!(paired["fingerprint"], json!(fingerprint));

    // The hash of what the listener serves, read two ways: out of the served certificate, and
    // from the key on disk.
    let served = served_certificate(address, &fingerprint).await;
    let from_certificate =
        imperium_core::tls_listener::spki_sha256_of_certificate(&served).unwrap();
    assert_eq!(
        imperium_core::tls_listener::normalise_fingerprint(&from_certificate),
        spki
    );
    assert_eq!(spki_of_key_on_disk(home.path()), spki);

    // A restart keeps it; so does a certificate file that no longer loads, which is made again
    // with the same key.
    drop(daemon);
    let paths = imperium_config::Paths::under(home.path());
    std::fs::write(
        paths.data_dir().join("phone-tls").join("cert.pem"),
        "damaged",
    )
    .unwrap();
    let (daemon, address, renewed) = tls_daemon(home.path()).await;
    assert_ne!(renewed, fingerprint, "a new certificate");
    let again = pair_over_rpc(&daemon, false).await;
    assert_eq!(again["spki_sha256"], json!(spki), "the same key");
    let served = served_certificate(address, &renewed).await;
    assert_eq!(
        imperium_core::tls_listener::normalise_fingerprint(
            &imperium_core::tls_listener::spki_sha256_of_certificate(&served).unwrap()
        ),
        spki
    );

    // `--new-certificate` makes a new key: the hash changes, and the listener serves it.
    let rotated = pair_over_rpc(&daemon, true).await;
    let new_spki = rotated["spki_sha256"].as_str().unwrap().to_string();
    assert_ne!(new_spki, spki);
    let new_fingerprint = rotated["fingerprint"].as_str().unwrap().to_string();
    assert_ne!(new_fingerprint, renewed);
    let served = served_certificate(address, &new_fingerprint).await;
    assert_eq!(
        imperium_core::tls_listener::normalise_fingerprint(
            &imperium_core::tls_listener::spki_sha256_of_certificate(&served).unwrap()
        ),
        new_spki
    );
    assert_eq!(spki_of_key_on_disk(home.path()), new_spki);
}

/// The phone listener speaks TLS 1.3 only: a client that offers only TLS 1.2, and would accept
/// the certificate, is refused.
#[tokio::test]
async fn a_tls_1_2_client_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (_daemon, address, fingerprint) = tls_daemon(home.path()).await;
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    let only_12 = imperium_core::tls_listener::pinned_client_config_for(
        &fingerprint,
        &[&rustls::version::TLS12],
    );
    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    let refused = tokio_rustls::TlsConnector::from(only_12)
        .connect(name.clone(), tcp)
        .await;
    assert!(refused.is_err(), "a TLS 1.2 client was served");

    let tcp = tokio::net::TcpStream::connect(address).await.unwrap();
    let served = tokio_rustls::TlsConnector::from(
        imperium_core::tls_listener::pinned_client_config(&fingerprint),
    )
    .connect(name, tcp)
    .await
    .unwrap();
    assert_eq!(
        served.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
}

/// Without `allow_lan` there is no certificate and the listener is plain HTTP on loopback.
#[tokio::test]
async fn a_loopback_listener_without_allow_lan_stays_plain() {
    let home = tempfile::tempdir().unwrap();
    let daemon = imperium_core::DaemonState::new(
        imperium_config::Paths::under(home.path()),
        settings("127.0.0.1:0", ""),
        None,
    );
    let address = daemon.start_phone().await.unwrap().unwrap();
    assert!(daemon.phone_fingerprint().is_none());
    assert_eq!(daemon.phone_url().unwrap(), format!("http://{address}/"));
    let paths = imperium_config::Paths::under(home.path());
    assert!(!paths.data_dir().join("phone-tls").exists());
}

/// Pairing with no phone listener at all: the link names only the relay (UX1/DEV-1). The phone
/// here speaks the relay and Noise protocols against the fake relay.
mod relay_only {
    use std::sync::Arc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use imperium_config::{CloudSecret, CloudSecrets, MemorySecrets, Paths, SecretStore};
    use imperium_core::{Connection, DaemonState};
    use imperium_protocol::PROTOCOL_VERSION;
    use imperium_protocol::jsonrpc::Outcome;
    use imperium_relay_fake::{Endpoint, FakeRelay, Link, Server};
    use imperium_remote_proto::control::{Connect, Control, LinkMessage};
    use imperium_remote_proto::frame::{CREDIT_WINDOW, RelayMessage};
    use imperium_remote_proto::keys::{
        Addr, NoiseKeypair, NoisePublicKey, PairingSecret, RelaySigningKey,
    };
    use imperium_remote_proto::noise::{Channel, Initiator, Mode};
    use imperium_remote_proto::ticket::Ticket;
    use serde_json::{Value, json};

    const HOST: &str = "relay.test";
    const ACCOUNT: &str = "test-device-key";

    fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    fn to_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// A daemon with default settings (so `phone.bind` is empty), signed in when `signed_in`.
    fn computer(home: &std::path::Path, signed_in: bool) -> Arc<DaemonState> {
        let secrets = Arc::new(MemorySecrets::new());
        if signed_in {
            CloudSecrets::new(Arc::clone(&secrets) as Arc<dyn SecretStore>)
                .store(CloudSecret::Key, ACCOUNT)
                .unwrap();
        }
        DaemonState::with_secrets(
            Paths::under(home),
            crate::common::config::default_settings(),
            None,
            secrets,
        )
    }

    /// One call of the desktop app, the user's own process.
    async fn app(daemon: &Arc<DaemonState>, method: &str, params: Value) -> Result<Value, String> {
        let mut connection = Connection::new(Arc::clone(daemon)).as_desktop_app_for_tests();
        let hello = json!({"client": {"name": "test", "version": "0"},
                           "protocol": PROTOCOL_VERSION});
        let mut outcome = None;
        for (id, method, params) in [(1, "system.handshake", hello), (2, method, params)] {
            let frame = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            let handled = connection.handle_text(&frame.to_string());
            let response = match (handled.response, handled.deferred) {
                (Some(response), _) => response,
                (None, Some(deferred)) => deferred.await,
                (None, None) => panic!("no reply to {method}"),
            };
            outcome = Some(response.outcome);
        }
        match outcome.unwrap() {
            Outcome::Result(value) => Ok(value),
            Outcome::Error(error) => Err(error.message),
        }
    }

    async fn next(link: &Link) -> Vec<u8> {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(bytes) = link.recv() {
                    return bytes;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a message within 10 s")
    }

    /// The next data of the session; `None` when the relay closed it.
    async fn data(link: &Link) -> Option<Vec<u8>> {
        loop {
            match RelayMessage::decode(&next(link).await) {
                Ok(RelayMessage::Data { message, .. }) => return Some(message),
                Ok(RelayMessage::Close { .. }) => return None,
                _ => {}
            }
        }
    }

    fn send(link: &Link, message: Vec<u8>) {
        let data = RelayMessage::Data {
            peer_id: 0,
            message,
        };
        link.send(&data.encode().unwrap()).unwrap();
    }

    /// Grants the computer its window and waits for the computer's own.
    async fn open_window(link: &Link) {
        let window = RelayMessage::Credit {
            peer_id: 0,
            bytes: CREDIT_WINDOW,
        };
        link.send(&window.encode().unwrap()).unwrap();
        while !matches!(
            RelayMessage::decode(&next(link).await),
            Ok(RelayMessage::Credit { .. })
        ) {}
    }

    /// A link the relay admitted with what `connect` made of its challenge.
    async fn dial(relay: &FakeRelay, connect: impl FnOnce([u8; 32]) -> Connect) -> Option<Link> {
        let link = relay.open(Endpoint::Phone, ACCOUNT).unwrap();
        let Ok(LinkMessage::Control(challenge)) = LinkMessage::decode(&next(&link).await) else {
            panic!("no challenge");
        };
        let Control::Challenge(challenge) = *challenge else {
            panic!("no challenge");
        };
        link.send(&Control::Connect(connect(challenge)).encode())
            .unwrap();
        let reply = next(&link).await;
        let accepted = matches!(
            LinkMessage::decode(&reply),
            Ok(LinkMessage::Control(control)) if *control == Control::Accepted
        );
        accepted.then_some(link)
    }

    /// The next message of the computer that answers `id` or is named `method`.
    async fn answer(link: &Link, channel: &mut Channel, id: u64, method: &str) -> Value {
        loop {
            let part = data(link).await.expect("the session is open");
            let Some(message) = channel.open(&part).unwrap() else {
                continue;
            };
            let value: Value = serde_json::from_slice(&message).unwrap();
            if value["id"] == id || value["method"] == method {
                return value;
            }
        }
    }

    fn ask(link: &Link, channel: &mut Channel, id: u64, method: &str, params: Value) {
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        for part in channel.seal(request.to_string().as_bytes()).unwrap() {
            send(link, part);
        }
    }

    struct Rig {
        daemon: Arc<DaemonState>,
        relay: FakeRelay,
        /// What `phone.pair` with `noise` answered: what the link is made of.
        link: Value,
        _server: Server,
        _home: tempfile::TempDir,
    }

    /// Signed in, Away from home on, registered at the fake relay, and a link shown.
    async fn rig() -> Rig {
        let relay = FakeRelay::new(HOST);
        relay.add_account(ACCOUNT);
        relay.enforce_credit();
        relay.set_now(unix_now());
        let server = Server::start(relay.clone()).await.unwrap();
        let home = tempfile::tempdir().unwrap();
        let daemon = computer(home.path(), true);
        daemon
            .remote()
            .set_relay_for_tests(HOST, &server.daemon_url());
        daemon.start_cloud();
        app(&daemon, "remote.enable", json!({})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while !relay.recorded().iter().any(|bytes| {
                matches!(
                    LinkMessage::decode(bytes),
                    Ok(LinkMessage::Control(control)) if *control == Control::Accepted
                )
            }) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the daemon registers");
        let link = app(&daemon, "phone.pair", json!({"noise": true}))
            .await
            .unwrap();
        Rig {
            daemon,
            relay,
            link,
            _server: server,
            _home: home,
        }
    }

    impl Rig {
        fn text(&self, field: &str) -> &str {
            self.link[field]
                .as_str()
                .unwrap_or_else(|| panic!("{field}"))
        }

        fn addr(&self) -> Addr {
            Addr(bytes(self.text("relay_addr")).try_into().unwrap())
        }

        fn computer_key(&self) -> NoisePublicKey {
            NoisePublicKey(bytes(self.text("noise_key")).try_into().unwrap())
        }

        fn secret(&self) -> PairingSecret {
            PairingSecret::from_bytes(&bytes(self.text("pair_secret")).try_into().unwrap())
        }

        fn ticket(&self) -> Ticket {
            Ticket::decode(&bytes(self.text("relay_ticket"))).unwrap()
        }

        async fn dial_pairing(&self, ticket: Ticket) -> Option<Link> {
            let (_, proof) = self.secret().derive(&self.addr());
            dial(&self.relay, |_| {
                Connect::pairing(self.addr(), ticket, proof)
            })
            .await
        }

        /// Pairs through the relay; the phone's bound ticket.
        async fn pair(&self, noise: &NoiseKeypair, phone: &RelaySigningKey) -> Ticket {
            let link = self.dial_pairing(self.ticket()).await.expect("admitted");
            let (psk, _) = self.secret().derive(&self.addr());
            let (initiator, first) = Initiator::start(
                Mode::Pairing(&psk),
                noise,
                &self.computer_key(),
                Some(&self.addr()),
            )
            .unwrap();
            open_window(&link).await;
            send(&link, first);
            let mut channel = initiator.finish(&data(&link).await.unwrap()).unwrap();
            let hello = json!({"name": "Relay phone",
                               "relay_key": to_hex(&phone.public().to_bytes())});
            for part in channel.seal(hello.to_string().as_bytes()).unwrap() {
                send(&link, part);
            }
            let answer = channel.open(&data(&link).await.unwrap()).unwrap().unwrap();
            let answer: Value = serde_json::from_slice(&answer).unwrap();
            Ticket::decode(&bytes(answer["ticket"].as_str().unwrap())).unwrap()
        }

        async fn session(
            &self,
            noise: &NoiseKeypair,
            phone: &RelaySigningKey,
            ticket: Ticket,
        ) -> (Link, Channel) {
            let link = dial(&self.relay, |challenge| {
                Connect::bound(phone, self.addr(), ticket, &challenge, &self.relay.host())
            })
            .await
            .expect("the relay admits the bound ticket");
            let (initiator, first) =
                Initiator::start(Mode::Bound, noise, &self.computer_key(), Some(&self.addr()))
                    .unwrap();
            open_window(&link).await;
            send(&link, first);
            let mut channel = initiator.finish(&data(&link).await.unwrap()).unwrap();
            let hello = json!({"client": {"name": "phone", "version": "0"},
                               "protocol": PROTOCOL_VERSION});
            ask(&link, &mut channel, 1, "system.handshake", hello);
            assert!(answer(&link, &mut channel, 1, "").await["result"].is_object());
            (link, channel)
        }
    }

    #[tokio::test]
    async fn without_a_listener_a_phone_pairs_reads_and_approves_through_the_relay() {
        let rig = rig().await;
        // No listener: nothing is bound, and the answer holds no address and no certificate.
        assert!(rig.daemon.start_phone().await.unwrap().is_none());
        assert!(rig.daemon.phone_url().is_none());
        assert!(rig.link["url"].is_null(), "{}", rig.link);
        assert!(rig.link["spki_sha256"].is_null(), "{}", rig.link);
        assert_eq!(rig.text("relay_host"), HOST);
        // The address in the link is the fingerprint the computer shows.
        let status = app(&rig.daemon, "remote.status", json!({})).await.unwrap();
        assert_eq!(status["fingerprint"], rig.text("relay_addr"));

        let noise = NoiseKeypair::generate();
        let phone = RelaySigningKey::generate();
        let ticket = rig.pair(&noise, &phone).await;
        let devices = rig.daemon.devices().list();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].scopes, ["read", "approve"]);

        let (link, mut channel) = rig.session(&noise, &phone, ticket).await;
        ask(&link, &mut channel, 2, "approvals.list", json!({}));
        assert!(answer(&link, &mut channel, 2, "").await["result"].is_object());
        ask(
            &link,
            &mut channel,
            3,
            "session.create",
            json!({"project_dir": "."}),
        );
        let refused = answer(&link, &mut channel, 3, "").await;
        assert_eq!(refused["error"]["code"], -32005, "{refused}");

        let approval =
            rig.daemon
                .approvals()
                .request(&rig.daemon, "push", "Push owner/repo#7".into());
        let requested = answer(&link, &mut channel, 0, "approval.requested").await;
        let id = requested["params"]["id"].as_u64().unwrap();
        let respond = json!({"id": id, "approve": true});
        ask(&link, &mut channel, 4, "approvals.respond", respond);
        let responded = answer(&link, &mut channel, 4, "").await;
        assert_eq!(responded["result"]["found"], true, "{responded}");
        assert!(
            tokio::time::timeout(Duration::from_secs(5), approval)
                .await
                .unwrap()
                .unwrap()
        );

        // The relay forwarded ciphertext only.
        let secret = bytes(rig.text("pair_secret"));
        for message in rig.relay.recorded() {
            for plain in [
                secret.as_slice(),
                rig.text("pair_secret").as_bytes(),
                b"approvals.respond",
                b"owner/repo#7",
                b"Relay phone",
            ] {
                assert!(!message.windows(plain.len()).any(|part| part == plain));
            }
        }

        // Revoking cuts the open session.
        app(&rig.daemon, "phone.revoke", json!({"id": devices[0].id}))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while data(&link).await.is_some() {}
        })
        .await
        .expect("the session is closed");
    }

    #[tokio::test]
    async fn a_changed_relay_key_and_a_used_pairing_ticket_are_refused() {
        let rig = rig().await;
        let (_, proof) = rig.secret().derive(&rig.addr());
        let other = Ticket::pairing(&RelaySigningKey::generate(), &proof, unix_now());
        assert!(rig.dial_pairing(other).await.is_none(), "another relay key");
        rig.pair(&NoiseKeypair::generate(), &RelaySigningKey::generate())
            .await;
        assert!(rig.dial_pairing(rig.ticket()).await.is_none(), "used");
        assert_eq!(rig.daemon.devices().list().len(), 1);
    }

    #[tokio::test]
    async fn a_signed_out_computer_offers_no_relay_in_a_pairing_link() {
        let home = tempfile::tempdir().unwrap();
        let daemon = computer(home.path(), true);
        daemon
            .remote()
            .set_relay_for_tests(HOST, "ws://127.0.0.1:1/v1/daemon");
        app(&daemon, "remote.enable", json!({})).await.unwrap();
        CloudSecrets::new(Arc::clone(daemon.secrets()))
            .delete(CloudSecret::Key)
            .unwrap();
        let link = app(&daemon, "phone.pair", json!({"noise": true}))
            .await
            .unwrap();
        assert!(link["pair_secret"].is_string(), "{link}");
        assert!(link["relay_ticket"].is_null(), "{link}");
    }

    #[tokio::test]
    async fn remote_status_says_whether_this_build_has_a_relay_address() {
        let home = tempfile::tempdir().unwrap();
        // The built-in relay host has no public address yet.
        let daemon = computer(home.path(), true);
        let status = app(&daemon, "remote.status", json!({})).await.unwrap();
        assert!(status["relay"].is_null(), "{status}");
        let refused = app(&daemon, "remote.enable", json!({})).await.unwrap_err();
        assert!(
            refused.contains("Imperium Cloud is not open yet"),
            "{refused}"
        );

        daemon
            .remote()
            .set_relay_for_tests(HOST, "ws://127.0.0.1:1/v1/daemon");
        let status = app(&daemon, "remote.status", json!({})).await.unwrap();
        assert_eq!(status["on"], false);
        assert_eq!(status["relay"], HOST);
    }
}
