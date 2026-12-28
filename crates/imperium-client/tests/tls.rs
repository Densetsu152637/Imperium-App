//! The pinned TLS client against a server of its own: a matching pin connects and the token
//! reaches the upgrade; a pin that does not match fails before any request is sent; a
//! self-signed certificate without a pin is refused; TLS 1.2 is refused; no plain or
//! unauthenticated connection is ever made; and the token is in no error text.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use imperium_client::{Client, ClientError, SpkiPin, TlsFailure};
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::discovery::DaemonEndpoint;
use imperium_protocol::methods::{HandshakeResult, Peer};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

const TOKEN: &str = "sentinel-token-0123456789abcdef0123456789abcdef";

fn me() -> Peer {
    Peer {
        name: "test".into(),
        version: "0".into(),
    }
}

/// What a test server saw.
#[derive(Default)]
struct Seen {
    /// Upgrade requests read once a TLS handshake had finished.
    upgrades: usize,
    /// The `Authorization` headers of upgrades.
    authorization: Vec<String>,
    /// Connections whose TLS handshake finished.
    handshakes: usize,
}

struct Server {
    address: std::net::SocketAddr,
    pin: SpkiPin,
    seen: Arc<Mutex<Seen>>,
}

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// A self-signed TLS server that answers a client's WebSocket handshake like the daemon.
async fn serve(versions: &[&'static rustls::SupportedProtocolVersion]) -> Server {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let certificate = certified.cert.der().clone();
    let pin = SpkiPin::of_certificate(certificate.as_ref()).unwrap();
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(
        certified.signing_key.serialize_der(),
    ));
    let config = rustls::ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let record = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let acceptor = acceptor.clone();
            let record = Arc::clone(&record);
            tokio::spawn(async move {
                let Ok(mut stream) = acceptor.accept(tcp).await else {
                    return;
                };
                record.lock().unwrap().handshakes += 1;
                // Peek nothing: hand the stream to the WebSocket acceptor, counting what it reads
                // through the header callback. A client that stopped before the upgrade sends
                // nothing, and `accept_hdr_async` then fails without calling it.
                let headers = Arc::clone(&record);
                // The `Callback` trait fixes this closure's error type to tungstenite's
                // `ErrorResponse` (136 bytes); it cannot be boxed from here, and this closure only
                // ever returns `Ok`.
                #[allow(clippy::result_large_err)]
                let callback = move |request: &Request, response: Response| {
                    let mut seen = headers.lock().unwrap();
                    seen.upgrades += 1;
                    if let Some(value) = request.headers().get("authorization") {
                        seen.authorization
                            .push(value.to_str().unwrap_or_default().to_string());
                    }
                    Ok(response)
                };
                let Ok(mut socket) =
                    tokio_tungstenite::accept_hdr_async(&mut stream, callback).await
                else {
                    return;
                };
                let Some(Ok(Message::Text(text))) = socket.next().await else {
                    return;
                };
                let request: serde_json::Value = serde_json::from_str(text.as_str()).unwrap();
                let result = serde_json::to_value(HandshakeResult {
                    daemon: me(),
                    protocol: PROTOCOL_VERSION,
                    server: true,
                    secrets_fallback: None,
                })
                .unwrap();
                let reply =
                    serde_json::json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
                let _ = socket.send(Message::Text(reply.to_string().into())).await;
                // Keep the connection until the client is done.
                let _ = socket.next().await;
            });
        }
    });
    Server { address, pin, seen }
}

fn endpoint(server: &Server, token: &str) -> DaemonEndpoint {
    DaemonEndpoint {
        url: format!("wss://127.0.0.1:{}/rpc", server.address.port()),
        token: token.into(),
        pid: 0,
        protocol: PROTOCOL_VERSION,
        socket: None,
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

fn assert_no_token(error: &ClientError) {
    let text = format!("{error} {error:?}");
    assert!(!text.contains(TOKEN), "the token is in an error: {text}");
}

#[tokio::test]
async fn a_matching_pin_connects_and_sends_the_token_in_the_upgrade() {
    let server = serve(&[&rustls::version::TLS13]).await;
    let (client, _) =
        imperium_client::launch::attach_to(endpoint(&server, TOKEN), Some(server.pin), me(), None)
            .await
            .unwrap();
    assert!(client.daemon().server);
    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.authorization, [format!("Bearer {TOKEN}")]);
}

#[tokio::test]
async fn a_mismatched_pin_fails_before_any_request_is_sent() {
    let server = serve(&[&rustls::version::TLS13]).await;
    let other = serve(&[&rustls::version::TLS13]).await;
    assert_ne!(server.pin, other.pin);
    let error =
        imperium_client::launch::attach_to(endpoint(&server, TOKEN), Some(other.pin), me(), None)
            .await
            .unwrap_err();
    assert!(
        matches!(error, ClientError::Tls(TlsFailure::PinMismatch)),
        "{error:?}"
    );
    assert_no_token(&error);
    settle().await;
    let seen = server.seen.lock().unwrap();
    assert_eq!(seen.upgrades, 0, "the server saw an upgrade request");
    assert!(seen.authorization.is_empty());
}

#[tokio::test]
async fn a_self_signed_certificate_without_a_pin_is_refused() {
    let server = serve(&[&rustls::version::TLS13]).await;
    let error = Client::connect_pinned(&endpoint(&server, TOKEN), None, me())
        .await
        .unwrap_err();
    assert!(
        matches!(error, ClientError::Tls(TlsFailure::Handshake(_))),
        "{error:?}"
    );
    assert_no_token(&error);
    settle().await;
    assert_eq!(server.seen.lock().unwrap().upgrades, 0);
}

#[tokio::test]
async fn tls_1_2_is_refused_even_with_the_right_pin() {
    let server = serve(&[&rustls::version::TLS12]).await;
    let error = Client::connect_pinned(&endpoint(&server, TOKEN), Some(server.pin), me())
        .await
        .unwrap_err();
    assert_no_token(&error);
    assert!(
        matches!(error, ClientError::Tls(_) | ClientError::Connect(_)),
        "{error:?}"
    );
    settle().await;
    assert_eq!(server.seen.lock().unwrap().upgrades, 0);
}

#[tokio::test]
async fn a_tls_remote_is_never_tried_in_plain_text() {
    // A listener that is not TLS at all: whatever the client sends is recorded.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let received = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&received);
    tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let mut buffer = vec![0u8; 4096];
        if let Ok(read) = tcp.read(&mut buffer).await {
            record.lock().unwrap().extend_from_slice(&buffer[..read]);
        }
        // Then answer like a plain HTTP server would, to tempt a fallback.
        let _ =
            tokio::io::AsyncWriteExt::write_all(&mut tcp, b"HTTP/1.1 101 Switching\r\n\r\n").await;
    });
    let endpoint = DaemonEndpoint {
        url: format!("wss://127.0.0.1:{port}/rpc"),
        token: TOKEN.into(),
        pid: 0,
        protocol: PROTOCOL_VERSION,
        socket: None,
    };
    let pin = format!("sha256/{}=", "A".repeat(43)).parse().unwrap();
    let error = Client::connect_pinned(&endpoint, Some(pin), me())
        .await
        .unwrap_err();
    assert_no_token(&error);
    settle().await;
    let bytes = received.lock().unwrap().clone();
    assert_eq!(
        bytes.first(),
        Some(&0x16),
        "the first byte is a TLS handshake record"
    );
    assert!(
        !bytes.windows(3).any(|window| window == b"GET"),
        "a plain HTTP request was sent"
    );
    assert!(
        !String::from_utf8_lossy(&bytes).contains(TOKEN),
        "the token was sent"
    );
}

#[tokio::test]
async fn no_request_is_made_without_a_token_or_with_a_pin_on_plain_ws() {
    let server = serve(&[&rustls::version::TLS13]).await;
    let error = Client::connect_pinned(&endpoint(&server, ""), Some(server.pin), me())
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::Protocol(_)), "{error:?}");
    settle().await;
    assert_eq!(
        server.seen.lock().unwrap().handshakes,
        0,
        "it did not even connect"
    );

    let plain = DaemonEndpoint {
        url: "ws://127.0.0.1:1/rpc".into(),
        ..endpoint(&server, TOKEN)
    };
    let error = Client::connect_pinned(&plain, Some(server.pin), me())
        .await
        .unwrap_err();
    assert!(matches!(error, ClientError::Protocol(_)), "{error:?}");
    assert_no_token(&error);
}

#[tokio::test]
async fn the_token_is_not_sent_in_the_clear_to_another_machine() {
    let endpoint = DaemonEndpoint {
        // A documentation address (RFC 5737): never reached, because nothing is sent to it.
        url: "ws://192.0.2.1:7443/rpc".into(),
        token: TOKEN.into(),
        pid: 0,
        protocol: PROTOCOL_VERSION,
        socket: None,
    };
    let error = tokio::time::timeout(Duration::from_secs(5), Client::connect(&endpoint, me()))
        .await
        .expect("refused at once, without connecting")
        .unwrap_err();
    assert!(matches!(error, ClientError::Protocol(_)), "{error:?}");
    assert_no_token(&error);
}

#[tokio::test]
async fn an_address_with_a_user_name_or_another_scheme_is_refused() {
    let server = serve(&[&rustls::version::TLS13]).await;
    for url in [
        format!("wss://user:{TOKEN}@127.0.0.1:{}/rpc", server.address.port()),
        format!("https://127.0.0.1:{}/rpc", server.address.port()),
    ] {
        let endpoint = DaemonEndpoint {
            url: url.clone(),
            ..endpoint(&server, TOKEN)
        };
        let error = Client::connect_pinned(&endpoint, Some(server.pin), me())
            .await
            .unwrap_err();
        assert!(!format!("{error} {error:?}").contains(TOKEN), "{url}");
    }
    settle().await;
    assert_eq!(server.seen.lock().unwrap().handshakes, 0);
}
