//! The phone's link against a real daemon's phone listener (`phone.allow_lan`, so HTTPS and WSS
//! only) in this process: pairing by Noise keys over pinned TLS, the link, and an approval
//! answered from it; a device that was paired for a token keeps connecting until revoked. Also
//! the refusals: a wrong secret, and a listener whose key is not the pinned one.

use std::sync::Arc;
use std::time::Duration;

use imperium_phone_link::{
    Connection, LinkError, NoiseTransport, PinnedTls, SpkiPin, Token, hex_key,
};
use imperium_protocol::methods::{APPROVAL_REQUESTED, Peer};
use serde_json::{Value, json};

fn client() -> Peer {
    Peer {
        name: "phone-link-daemon-test".into(),
        version: "0".into(),
    }
}

/// A daemon whose phone listener serves TLS on a loopback port, and the pin a phone would get
/// from `phone.pair` (lowercase hex).
async fn tls_daemon(
    home: &std::path::Path,
) -> (
    Arc<imperium_core::DaemonState>,
    std::net::SocketAddr,
    SpkiPin,
) {
    let settings = imperium_config::Config::from_layers([
        imperium_config::Layer::defaults(),
        imperium_config::Layer::new(
            imperium_config::Source::User("test".into()),
            "[phone]\nbind = \"127.0.0.1:0\"\nallow_lan = true"
                .parse()
                .unwrap(),
        ),
    ])
    .settings()
    .unwrap();
    let daemon =
        // Secrets in memory only, never the OS keychain's real Imperium Cloud key.
        imperium_core::DaemonState::with_secrets(
            imperium_config::Paths::under(home),
            settings,
            None,
            Arc::new(imperium_config::MemorySecrets::default()),
        );
    let address = daemon.start_phone().await.unwrap().unwrap();
    let spki = imperium_core::tls_listener::normalise_fingerprint(
        &daemon
            .phone_spki_sha256()
            .expect("a TLS listener has a key"),
    );
    (daemon, address, SpkiPin::parse(&spki).unwrap())
}

/// What a version 2 link gives the phone: its Noise transport and the one-time secret.
fn link_offer(
    daemon: &imperium_core::DaemonState,
    address: std::net::SocketAddr,
    spki: SpkiPin,
) -> (NoiseTransport, [u8; 32]) {
    daemon.devices().new_code();
    let (key, secret) = daemon
        .devices()
        .noise_link(daemon.secrets().as_ref())
        .unwrap();
    let transport = NoiseTransport::new(
        &format!("wss://{address}/noise"),
        spki,
        hex_key(&key).unwrap(),
    )
    .unwrap();
    (transport, hex_key(&secret).unwrap())
}

/// The next notification named `method`, skipping others.
async fn notification(connection: &mut Connection, method: &str) -> Value {
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), connection.next_notification())
            .await
            .expect("a notification within 10 s")
            .unwrap();
        if next.method == method {
            return next.params;
        }
    }
}

#[tokio::test]
async fn a_phone_pairs_over_pinned_tls_and_approves_a_queued_action() {
    let home = tempfile::tempdir().unwrap();
    let (daemon, address, spki) = tls_daemon(home.path()).await;

    let (transport, secret) = link_offer(&daemon, address, spki);
    let paired = transport.pair(&secret, "Harness phone").await.unwrap();
    let devices = daemon.devices().list();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Harness phone");
    assert_eq!(devices[0].id, paired.device_id);
    assert!(
        !format!("{paired:?}").contains(paired.token.expose()),
        "the token is redacted"
    );

    // The secret worked once.
    let again = transport.pair(&secret, "Second").await;
    assert!(
        matches!(again, Err(LinkError::PairingRefused(_))),
        "{again:?}"
    );

    // The link with the device key, then an approval queued by unattended work.
    let mut connection = Connection::open(&transport, &paired.token, client())
        .await
        .unwrap();
    assert!(!connection.daemon().daemon.name.is_empty());
    let answer =
        daemon
            .approvals()
            .request(&daemon, "push", "Push the fix for owner/repo#7".into());
    let requested = notification(&mut connection, APPROVAL_REQUESTED).await;
    let id = requested["id"].as_u64().unwrap();
    assert_eq!(requested["kind"], "push");

    let listed = connection
        .call_value("approvals.list", json!({}))
        .await
        .unwrap();
    assert_eq!(listed["approvals"][0]["id"], id, "{listed}");

    let responded = connection
        .call_value("approvals.respond", json!({"id": id, "approve": true}))
        .await
        .unwrap();
    assert_eq!(responded["found"], true);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), answer)
            .await
            .unwrap()
            .unwrap(),
        "the approval was approved"
    );

    // A phone cannot start a session.
    let refused = connection
        .call_value("session.create", json!({"project_dir": "."}))
        .await;
    assert!(
        matches!(&refused, Err(LinkError::Rpc(error)) if error.code == -32005),
        "{refused:?}"
    );

    // Revoked while connected: the link ends as one that is worth another try, and that try says
    // that the phone is not paired any more.
    assert!(daemon.devices().revoke(&paired.device_id).unwrap());
    let lost = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Err(error) = connection.next_notification().await {
                return error;
            }
        }
    })
    .await
    .expect("the computer closes the revoked phone's link");
    assert!(lost.is_retryable(), "{lost:?}");
    let again = Connection::open(&transport, &paired.token, client()).await;
    assert!(matches!(again, Err(LinkError::Unauthorized)));
}

/// A device paired for a token, as apps paired before this version were.
#[tokio::test]
async fn a_token_device_keeps_working_until_revoked() {
    let home = tempfile::tempdir().unwrap();
    let (daemon, address, spki) = tls_daemon(home.path()).await;
    let code = daemon.devices().new_code().code;
    let (id, token) = daemon.devices().pair(&code, "Old phone").unwrap();
    let token = Token::new(token);
    let transport = PinnedTls::new(&format!("wss://{address}/rpc"), spki).unwrap();
    Connection::open(&transport, &token, client())
        .await
        .unwrap();
    assert!(daemon.devices().revoke(&id).unwrap());
    let again = Connection::open(&transport, &token, client()).await;
    assert!(matches!(again, Err(LinkError::Unauthorized)));
}

#[tokio::test]
async fn a_wrong_secret_is_refused_and_pairs_nothing() {
    let home = tempfile::tempdir().unwrap();
    let (daemon, address, spki) = tls_daemon(home.path()).await;
    let (transport, mut secret) = link_offer(&daemon, address, spki);
    secret[0] ^= 1;
    let refused = transport.pair(&secret, "Guesser").await;
    assert!(
        matches!(refused, Err(LinkError::PairingRefused(_))),
        "{refused:?}"
    );
    assert!(daemon.devices().list().is_empty());
}

#[tokio::test]
async fn a_listener_without_the_pinned_key_never_sees_the_secret() {
    let home = tempfile::tempdir().unwrap();
    let (daemon, address, spki) = tls_daemon(home.path()).await;
    let mut other = spki.to_hex().into_bytes();
    other[0] = if other[0] == b'0' { b'1' } else { b'0' };
    let other = SpkiPin::parse(std::str::from_utf8(&other).unwrap()).unwrap();
    let (wrong_pin, secret) = link_offer(&daemon, address, other);
    let refused = wrong_pin.pair(&secret, "Phone").await;
    assert!(
        matches!(refused, Err(LinkError::PinMismatch)),
        "{refused:?}"
    );
    assert!(daemon.devices().list().is_empty());
}
