//! The remote TLS listener (`remote_tls`, docs/02-architecture.md#remote-tls-listener) on
//! ephemeral loopback ports: it stays off without a long enough token and on a non-loopback
//! address without the override; a client with the token and the pin connects; no token or a
//! wrong one gets 401 before any frame, late from the sixth failure a minute, while the right
//! token is never delayed; only `/rpc` is served; TLS 1.2 is refused; an idle handshake is closed
//! at 10 s; the generated key is kept (and `0600` on Unix); an operator certificate is served
//! with its own pin; the reserved slots and a flood leave the owner a way in; and the calls only
//! the local socket may make stay refused over it, with `-32010` on a server.

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use imperium_config::{DirectorySecrets, Paths, Settings};
use imperium_core::DaemonState;
use imperium_core::remote_tls::{self, RemoteTls, StartError};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::jsonrpc::{codes, server_features};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn settings(extra: &str) -> Settings {
    common::config::settings(format!(
        "[models]\ndefault = \"fake:m\"\n[endpoints.fake]\nbase_url = \"http://127.0.0.1:9/v1\"\n[workflow]\nenabled = false\n{extra}"
    ))
}

/// A home with a secrets folder (as Docker secrets are) holding `secrets`.
struct Home {
    dir: tempfile::TempDir,
}

impl Home {
    fn new(secrets: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("secrets")).unwrap();
        for (name, value) in secrets {
            let file = dir.path().join("secrets").join(name);
            std::fs::write(&file, value).unwrap();
            make_private(&file);
        }
        Home { dir }
    }

    fn with_token() -> Self {
        Home::new(&[("imperium-remote-token", TOKEN)])
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// A daemon over this home whose `[remote.tls]` table is `remote`; `server` turns server mode
    /// on.
    fn daemon(&self, remote: &str, server: bool) -> Arc<DaemonState> {
        let mut settings = settings(&format!("[remote.tls]\n{remote}"));
        settings.daemon.server = server;
        // Secrets are a folder of files, as the server image's Docker secrets are.
        settings.secrets.store = imperium_config::SecretsStore::Directory;
        settings.secrets.directory = self.path().join("secrets");
        DaemonState::with_secrets(
            Paths::under(self.path()),
            settings,
            None,
            Arc::new(DirectorySecrets::new(self.path().join("secrets"))),
        )
    }
}

const LOOPBACK: &str = "listen = \"127.0.0.1:0\"";

async fn listening(home: &Home, server: bool) -> (Arc<DaemonState>, RemoteTls) {
    let daemon = home.daemon(LOOPBACK, server);
    let listener = remote_tls::start(&daemon)
        .await
        .unwrap()
        .expect("listen is set");
    (daemon, listener)
}

async fn tls(
    address: SocketAddr,
    pin: &str,
    versions: &[&'static rustls::SupportedProtocolVersion],
) -> std::io::Result<TlsStream<TcpStream>> {
    let config = imperium_core::tls_listener::spki_pinned_client_config(pin, versions);
    let tcp = TcpStream::connect(address).await?;
    let name = rustls::pki_types::ServerName::try_from("127.0.0.1").unwrap();
    tokio_rustls::TlsConnector::from(config)
        .connect(name, tcp)
        .await
}

type Socket = WebSocketStream<TlsStream<TcpStream>>;

/// A WebSocket to `path`, presenting `authorization` (a whole header value) when given.
async fn websocket(
    listener: &RemoteTls,
    path: &str,
    authorization: Option<&str>,
) -> Result<Socket, tungstenite::Error> {
    let stream = tls(listener.address(), listener.pin(), rustls::DEFAULT_VERSIONS)
        .await
        .map_err(tungstenite::Error::Io)?;
    let mut request = format!("wss://{}{path}", listener.address())
        .into_client_request()
        .unwrap();
    if let Some(value) = authorization {
        request
            .headers_mut()
            .insert("Authorization", value.parse().unwrap());
    }
    tokio_tungstenite::client_async(request, stream)
        .await
        .map(|(socket, _)| socket)
}

/// Readable by the owner only: mode 0600, or on Windows an entry for the user alone (a temporary
/// folder may let other accounts in, such as a sandbox's, and its files inherit that).
fn make_private(_file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    #[cfg(windows)]
    imperium_ipc::restrict_to_current_user(_file).unwrap();
}

/// Lets every other user read `file`: mode 0644, or an Everyone entry on Windows.
#[cfg(any(unix, windows))]
fn make_readable_by_all(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    #[cfg(windows)]
    {
        let granted = std::process::Command::new("icacls")
            .arg(file)
            .args(["/grant", "*S-1-1-0:(R)"])
            .output()
            .unwrap();
        assert!(granted.status.success(), "{granted:?}");
    }
}

fn bearer() -> String {
    format!("Bearer {TOKEN}")
}

/// The HTTP status a refused upgrade got.
fn status(result: Result<Socket, tungstenite::Error>) -> u16 {
    match result {
        Err(tungstenite::Error::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("expected an HTTP refusal, got {other}"),
        Ok(_) => panic!("expected an HTTP refusal, got a WebSocket"),
    }
}

async fn call<S>(socket: &mut WebSocketStream<S>, id: u64, method: &str, params: Value) -> Value
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(20), socket.next())
            .await
            .expect("a reply within 20 s")
            .unwrap()
            .unwrap();
        let value: Value = serde_json::from_str(message.to_text().unwrap()).unwrap();
        if value["id"] == id {
            return value;
        }
    }
}

async fn handshake<S: AsyncRead + AsyncWrite + Unpin>(socket: &mut WebSocketStream<S>) -> Value {
    let reply = call(
        socket,
        1,
        "system.handshake",
        json!({"client": {"name": "remote", "version": "0"}, "protocol": PROTOCOL_VERSION}),
    )
    .await;
    assert!(reply["result"].is_object(), "{reply}");
    reply["result"].clone()
}

/// The log lines written while `run` runs, on this thread.
async fn logged<T>(run: impl std::future::Future<Output = T>) -> (T, String) {
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let output = run.await;
    drop(guard);
    let text = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
    (output, text)
}

#[tokio::test]
async fn without_a_token_or_with_a_short_one_the_listener_stays_off_with_a_log_line() {
    let home = Home::new(&[]);
    let daemon = home.daemon(LOOPBACK, false);
    let (started, log) = logged(remote_tls::start(&daemon)).await;
    assert!(
        matches!(started, Err(StartError::NoToken(_))),
        "{started:?}"
    );
    assert!(log.contains("the remote TLS listener is off"), "{log}");
    assert!(log.contains("imperium-remote-token"), "{log}");
    assert!(!remote_tls_info(home.path()).exists());

    let short = "a".repeat(31);
    let home = Home::new(&[("imperium-remote-token", &short)]);
    let daemon = home.daemon(LOOPBACK, false);
    let (started, log) = logged(remote_tls::start(&daemon)).await;
    assert!(
        matches!(started, Err(StartError::ShortToken(_))),
        "{started:?}"
    );
    assert!(log.contains("shorter than 32 bytes"), "{log}");
    assert!(
        !log.contains(&short),
        "the log names the secret, never its value"
    );

    // Unset, it is simply off.
    let daemon = Home::with_token().daemon("", false);
    assert!(remote_tls::start(&daemon).await.unwrap().is_none());
}

fn remote_tls_info(home: &Path) -> std::path::PathBuf {
    imperium_config::RemoteTlsInfo::file(Paths::under(home).data_dir())
}

#[tokio::test]
async fn a_non_loopback_address_needs_allow_non_loopback() {
    let home = Home::with_token();
    let daemon = home.daemon("listen = \"0.0.0.0:0\"", false);
    let started = remote_tls::start(&daemon).await;
    assert!(
        matches!(started, Err(StartError::NotLoopback(_))),
        "{started:?}"
    );
    let daemon = home.daemon("listen = \"not an address\"", false);
    assert!(matches!(
        remote_tls::start(&daemon).await,
        Err(StartError::InvalidListen(_))
    ));
}

#[tokio::test]
async fn the_right_token_and_pin_connect_and_handshake() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    assert!(listener.pin().starts_with("sha256/"), "{}", listener.pin());
    let mut socket = websocket(&listener, "/rpc", Some(&bearer())).await.unwrap();
    let shaken = handshake(&mut socket).await;
    assert_eq!(shaken["server"], false, "{shaken}");
    let listed = call(&mut socket, 2, "session.list", json!({})).await;
    assert!(listed["result"].is_object(), "{listed}");

    // The browser form of the token, as a subprotocol, works too.
    let stream = tls(listener.address(), listener.pin(), rustls::DEFAULT_VERSIONS)
        .await
        .unwrap();
    let mut request = format!("wss://{}/rpc", listener.address())
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("imperium.v0, imperium.token.{TOKEN}")
            .parse()
            .unwrap(),
    );
    let (mut socket, _) = tokio_tungstenite::client_async(request, stream)
        .await
        .unwrap();
    handshake(&mut socket).await;

    // A client given another pin does not get past TLS.
    let wrong = format!("sha256/{}", "A".repeat(43) + "=");
    assert!(
        tls(listener.address(), &wrong, rustls::DEFAULT_VERSIONS)
            .await
            .is_err()
    );

    // `imperium server info` finds the address and pin.
    let info: imperium_config::RemoteTlsInfo =
        serde_json::from_slice(&std::fs::read(remote_tls_info(home.path())).unwrap()).unwrap();
    assert_eq!(info.address, listener.address().to_string());
    assert_eq!(info.pin, listener.pin());
}

#[tokio::test]
async fn no_token_and_a_wrong_token_get_401_before_any_frame() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    assert_eq!(status(websocket(&listener, "/rpc", None).await), 401);
    let wrong = format!("Bearer {}", TOKEN.replace('0', "1"));
    assert_eq!(
        status(websocket(&listener, "/rpc", Some(&wrong)).await),
        401
    );
}

/// Five failures a minute are answered at once; the sixth waits. Meanwhile the right token from
/// the same address connects and completes the handshake within 1 s.
#[tokio::test]
async fn the_sixth_failure_is_answered_late_and_the_owner_is_not() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    for _ in 0..5 {
        let began = Instant::now();
        assert_eq!(status(websocket(&listener, "/rpc", None).await), 401);
        assert!(began.elapsed() < Duration::from_millis(800));
    }
    let delayed = {
        let address = listener.address();
        let pin = listener.pin().to_string();
        tokio::spawn(async move {
            let began = Instant::now();
            let stream = tls(address, &pin, rustls::DEFAULT_VERSIONS).await.unwrap();
            let request = format!("wss://{address}/rpc")
                .into_client_request()
                .unwrap();
            let refused = tokio_tungstenite::client_async(request, stream).await;
            (status(refused.map(|(socket, _)| socket)), began.elapsed())
        })
    };
    // While the sixth waits for its 401, the owner gets in at once.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let began = Instant::now();
    let mut socket = websocket(&listener, "/rpc", Some(&bearer())).await.unwrap();
    handshake(&mut socket).await;
    assert!(
        began.elapsed() < Duration::from_secs(1),
        "the owner took {:?}",
        began.elapsed()
    );
    let (code, took) = delayed.await.unwrap();
    assert_eq!(code, 401);
    assert!(
        took >= Duration::from_millis(900),
        "the sixth 401 came after {took:?}"
    );
}

#[tokio::test]
async fn only_rpc_is_served_and_any_other_path_is_401_before_authentication() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    for path in ["/", "/pair", "/v1/models", "/rpc/x"] {
        assert_eq!(
            status(websocket(&listener, path, Some(&bearer())).await),
            404,
            "{path}"
        );
        assert_eq!(
            status(websocket(&listener, path, None).await),
            401,
            "{path}"
        );
    }
}

#[tokio::test]
async fn tls_1_2_is_refused() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    assert!(
        tls(
            listener.address(),
            listener.pin(),
            &[&rustls::version::TLS12]
        )
        .await
        .is_err()
    );
    let served = tls(listener.address(), listener.pin(), rustls::DEFAULT_VERSIONS)
        .await
        .unwrap();
    assert_eq!(
        served.get_ref().1.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
}

#[tokio::test]
async fn an_idle_handshake_is_closed_at_10_s() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    let mut idle = TcpStream::connect(listener.address()).await.unwrap();
    let began = Instant::now();
    let mut byte = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(15), idle.read(&mut byte))
        .await
        .expect("closed within 15 s");
    assert!(matches!(read, Ok(0) | Err(_)), "{read:?}");
    let took = began.elapsed();
    assert!(
        took >= Duration::from_secs(9) && took < Duration::from_secs(13),
        "closed after {took:?}"
    );
}

#[tokio::test]
async fn the_generated_key_is_kept_across_restarts() {
    let home = Home::with_token();
    let (_daemon, first) = listening(&home, false).await;
    let pin = first.pin().to_string();
    drop(first);
    let key = Paths::under(home.path())
        .data_dir()
        .join("tls")
        .join("key.pem");
    assert!(key.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    }
    let (_daemon, again) = listening(&home, false).await;
    assert_eq!(again.pin(), pin);
}

/// A kept key file another user could read is refused rather than served.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn a_loose_key_file_keeps_the_listener_off() {
    let home = Home::with_token();
    let (_daemon, first) = listening(&home, false).await;
    drop(first);
    let key = Paths::under(home.path())
        .data_dir()
        .join("tls")
        .join("key.pem");
    make_readable_by_all(&key);
    let daemon = home.daemon(LOOPBACK, false);
    assert!(matches!(
        remote_tls::start(&daemon).await,
        Err(StartError::LooseKey(_))
    ));
    // `imperium server info` no longer shows the first start's address and pin.
    assert!(!remote_tls_info(home.path()).exists());
}

/// An operator key secret another user could read is refused too.
#[cfg(any(unix, windows))]
#[tokio::test]
async fn a_loose_operator_key_keeps_the_listener_off() {
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    let home = Home::new(&[
        ("imperium-remote-token", TOKEN),
        ("imperium-tls-cert", &certificate.pem()),
        ("imperium-tls-key", &key.serialize_pem()),
    ]);
    make_readable_by_all(&home.path().join("secrets").join("imperium-tls-key"));
    let daemon = home.daemon(LOOPBACK, false);
    assert!(matches!(
        remote_tls::start(&daemon).await,
        Err(StartError::LooseKey(_))
    ));
}

#[tokio::test]
async fn an_operator_certificate_is_served_with_its_own_pin() {
    let key = rcgen::KeyPair::generate().unwrap();
    let certificate = rcgen::CertificateParams::new(vec!["127.0.0.1".into()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    // The pin is the SHA-256 of the key's SubjectPublicKeyInfo, worked out from the key itself.
    let expected = {
        use base64::Engine as _;
        use sha2::Digest as _;
        format!(
            "sha256/{}",
            base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(
                rcgen::PublicKeyData::subject_public_key_info(&key)
            ))
        )
    };
    let home = Home::new(&[
        ("imperium-remote-token", TOKEN),
        ("imperium-tls-cert", &certificate.pem()),
        ("imperium-tls-key", &key.serialize_pem()),
    ]);
    let (_daemon, listener) = listening(&home, false).await;
    assert_eq!(listener.pin(), expected);
    let mut socket = websocket(&listener, "/rpc", Some(&bearer())).await.unwrap();
    handshake(&mut socket).await;
    // Nothing was generated.
    assert!(
        !Paths::under(home.path())
            .data_dir()
            .join("tls")
            .join("key.pem")
            .exists()
    );

    // A certificate without its key is refused, not replaced by a generated one.
    let half = Home::new(&[
        ("imperium-remote-token", TOKEN),
        ("imperium-tls-cert", &certificate.pem()),
    ]);
    let daemon = half.daemon(LOOPBACK, false);
    assert!(matches!(
        remote_tls::start(&daemon).await,
        Err(StartError::HalfCertificate { .. })
    ));
    // A key that is not the certificate's is refused, and its bytes are not in the reason.
    let other = rcgen::KeyPair::generate().unwrap();
    let mismatched = Home::new(&[
        ("imperium-remote-token", TOKEN),
        ("imperium-tls-cert", &certificate.pem()),
        ("imperium-tls-key", &other.serialize_pem()),
    ]);
    let daemon = mismatched.daemon(LOOPBACK, false);
    let refused = remote_tls::start(&daemon).await.unwrap_err();
    assert!(matches!(refused, StartError::OperatorCertificate { .. }));
    assert!(!refused.to_string().contains("PRIVATE KEY"), "{refused}");
}

/// A plugin with a command hook, which needs an approval to load.
fn plugin(home: &Path) {
    let folder = Paths::under(home).config_dir().join("plugins/p");
    std::fs::create_dir_all(folder.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(folder.join("hooks")).unwrap();
    std::fs::write(folder.join(".claude-plugin/plugin.json"), r#"{"name":"p"}"#).unwrap();
    std::fs::write(
        folder.join("hooks/hooks.json"),
        r#"{"hooks":{"PreToolUse":[{"matcher":"*","hooks":[{"type":"command","command":"true"}]}]}}"#,
    )
    .unwrap();
}

/// A desktop-only call over TLS: `-32010` on a server, and refused as not from the local socket
/// elsewhere.
#[tokio::test]
async fn desktop_only_calls_are_refused_over_tls() {
    let shown = json!({"name": "p", "sha256": "0", "runs_digest": "0"});

    let home = Home::with_token();
    plugin(home.path());
    let (_daemon, listener) = listening(&home, true).await;
    let mut socket = websocket(&listener, "/rpc", Some(&bearer())).await.unwrap();
    assert_eq!(handshake(&mut socket).await["server"], true);
    let reply = call(&mut socket, 2, "plugins.approval_challenge", shown.clone()).await;
    assert_eq!(
        reply["error"]["code"],
        codes::UNAVAILABLE_ON_SERVER,
        "{reply}"
    );
    assert_eq!(
        reply["error"]["data"]["feature"],
        server_features::PLUGIN_APPROVAL
    );

    let home = Home::with_token();
    plugin(home.path());
    let (_daemon, listener) = listening(&home, false).await;
    let mut socket = websocket(&listener, "/rpc", Some(&bearer())).await.unwrap();
    handshake(&mut socket).await;
    let reply = call(&mut socket, 2, "plugins.approval_challenge", shown).await;
    assert_ne!(
        reply["error"]["code"],
        codes::UNAVAILABLE_ON_SERVER,
        "{reply}"
    );
    let message = reply["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("local socket"), "{reply}");
}

/// With every unauthenticated slot taken (the tarpit full of delayed 401s, the pre-auth pool
/// full of idle connections), a client with the token still gets in: it evicts an idle one.
#[tokio::test]
async fn an_authenticated_client_connects_with_all_unauthenticated_slots_taken() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    // The tarpit: 30 failures from this address, past the five answered at once, each waiting
    // for a delayed 401 (the later ones 30 s); the 16 newest stay.
    let mut failing = Vec::new();
    for _ in 0..30 {
        let address = listener.address();
        let pin = listener.pin().to_string();
        failing.push(tokio::spawn(async move {
            let Ok(stream) = tls(address, &pin, rustls::DEFAULT_VERSIONS).await else {
                return;
            };
            let request = format!("wss://{address}/rpc")
                .into_client_request()
                .unwrap();
            let _ = tokio_tungstenite::client_async(request, stream).await;
        }));
    }
    // 16 handshakes a second from one address: all 30 are in after 2 s.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    // The pre-auth pool: 32 idle connections.
    let mut idle = Vec::new();
    for _ in 0..32 {
        idle.push(TcpStream::connect(listener.address()).await.unwrap());
    }
    // The rate admits 16 a second from one address: wait until all 32 hold a slot.
    tokio::time::sleep(Duration::from_millis(2300)).await;
    let began = Instant::now();
    let mut socket = websocket(&listener, "/rpc", Some(&bearer())).await.unwrap();
    handshake(&mut socket).await;
    assert!(
        began.elapsed() < Duration::from_secs(3),
        "{:?}",
        began.elapsed()
    );
    drop(idle);
    for task in failing {
        task.abort();
    }
}

/// The smoke test: a seeded flooder opens about 100 connections a second from the owner's
/// address and holds them; a correct-token client retrying with back-off gets in within 60 s.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_correct_token_client_gets_in_through_a_flood() {
    let home = Home::with_token();
    let (_daemon, listener) = listening(&home, false).await;
    let address = listener.address();
    let flooding = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let flooder = {
        let flooding = Arc::clone(&flooding);
        tokio::spawn(async move {
            let mut seed: u64 = 0x5EED;
            let mut held = std::collections::VecDeque::new();
            while flooding.load(std::sync::atomic::Ordering::Relaxed) {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                if let Ok(stream) = TcpStream::connect(address).await {
                    held.push_back(stream);
                }
                // Each held about 3 s, so the client side stays bounded.
                while held.len() > 300 {
                    held.pop_front();
                }
                tokio::time::sleep(Duration::from_millis(5 + (seed >> 33) % 11)).await;
            }
        })
    };
    tokio::time::sleep(Duration::from_secs(3)).await;
    let began = Instant::now();
    let mut backoff = Duration::from_millis(100);
    let mut attempts = 0;
    loop {
        attempts += 1;
        let tried = tokio::time::timeout(
            Duration::from_secs(12),
            websocket(&listener, "/rpc", Some(&bearer())),
        )
        .await;
        if let Ok(Ok(mut socket)) = tried {
            handshake(&mut socket).await;
            break;
        }
        assert!(
            began.elapsed() < Duration::from_secs(60),
            "not in after {attempts} attempts in 60 s"
        );
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(1));
    }
    flooding.store(false, std::sync::atomic::Ordering::Relaxed);
    flooder.await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(60));
}

/// A session on disk, archived, for the daemon to load.
fn archived_session(home: &Home, id: &str) {
    let sessions = Paths::under(home.path()).data_dir().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    let said = json!({"agent_id": "root", "event": {"type": "turn_started", "text": "hello"}});
    std::fs::write(sessions.join(format!("{id}.jsonl")), format!("{said}\n")).unwrap();
    let meta = json!({"project_dir": home.path(), "archived": true, "title": "Said hello"});
    std::fs::write(sessions.join(format!("{id}.meta.json")), meta.to_string()).unwrap();
}

/// A session bundle made and fetched over the listener is the file on the daemon's disk, on a
/// desktop's daemon and on a server; without the token there is no connection to ask over.
#[tokio::test]
async fn a_session_bundle_is_fetched_in_chunks_over_tls() {
    use base64::Engine as _;
    const CHUNK: u64 = 300;

    for server in [false, true] {
        let home = Home::with_token();
        archived_session(&home, "s1");
        let (daemon, listener) = listening(&home, server).await;
        daemon.resume_sessions();
        assert_eq!(status(websocket(&listener, "/rpc", None).await), 401);
        let mut socket = websocket(&listener, "/rpc", Some(&bearer())).await.unwrap();
        handshake(&mut socket).await;

        let session = json!({"session_id": "s1"});
        let early = call(&mut socket, 2, "session.bundle", session.clone()).await;
        assert_eq!(early["error"]["code"], codes::INVALID_PARAMS, "{early}");
        let preview = json!({"session_id": "s1", "dry_run": true});
        let preview = call(&mut socket, 3, "session.bundle", preview).await;
        assert!(preview["result"]["report"].is_object(), "{preview}");
        assert!(preview["result"]["file"].is_null(), "{preview}");
        let made = call(&mut socket, 4, "session.bundle", session).await;
        let file = &made["result"]["file"];
        let name = file["name"].as_str().unwrap_or_else(|| panic!("{made}"));
        let on_disk = std::fs::read(file["path"].as_str().unwrap()).unwrap();
        assert_eq!(file["size"], on_disk.len());
        assert!(on_disk.len() as u64 > CHUNK, "more than one part");

        let mut fetched = Vec::new();
        let mut id = 10;
        while fetched.len() < on_disk.len() {
            let part = json!({"name": name, "offset": fetched.len(), "len": CHUNK});
            let part = call(&mut socket, id, "session.bundle_read", part).await;
            let data = part["result"]["data"].as_str();
            let data = data.unwrap_or_else(|| panic!("{part}"));
            let data = base64::engine::general_purpose::STANDARD
                .decode(data)
                .unwrap();
            assert!(!data.is_empty(), "the file ended early");
            fetched.extend(data);
            id += 1;
        }
        assert_eq!(fetched, on_disk);

        for (name, len) in [
            (name.to_string(), 4 * 1024 * 1024 + 1),
            (format!("../exports/{name}"), 1),
            (format!(r"..\exports\{name}"), 1),
            (format!("C:{name}"), 1),
            ("written.json".to_string(), 1),
        ] {
            let params = json!({"name": name, "offset": 0, "len": len});
            let refused = call(&mut socket, 500, "session.bundle_read", params).await;
            assert_eq!(refused["error"]["code"], codes::INVALID_PARAMS, "{refused}");
        }

        let named = json!({"name": name});
        let removed = call(&mut socket, 600, "session.bundle_remove", named).await;
        assert!(removed["result"].is_object(), "{removed}");
        let gone = json!({"name": name, "offset": 0, "len": 1});
        let gone = call(&mut socket, 601, "session.bundle_read", gone).await;
        assert_eq!(gone["error"]["code"], codes::INVALID_PARAMS, "{gone}");
    }
}
