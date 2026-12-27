//! Runs the `imperium-phone-harness` binary with a scripted phone client (the pairing client in
//! `imperium-phone-link`) and checks its exit status: 0 when the phone approves, 1 when it
//! denies, 2 when nothing answers within the timeout, and 3 for bad arguments.

use std::process::Stdio;
use std::time::Duration;

use imperium_phone_link::{Connection, NoiseTransport, PairTrust, PairUri};
use imperium_protocol::methods::{APPROVAL_REQUESTED, Peer};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};

const HARNESS: &str = env!("CARGO_BIN_EXE_imperium-phone-harness");

/// A running harness and the pairing URI it printed.
struct Harness {
    child: Child,
    printed: String,
    uri: PairUri,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

async fn start(args: &[&str]) -> Harness {
    let mut child = Command::new(HARNESS)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("the harness starts");
    let stdout = child.stdout.take().unwrap();
    let printed = tokio::time::timeout(
        Duration::from_secs(60),
        BufReader::new(stdout).lines().next_line(),
    )
    .await
    .expect("a pairing URI within 60 s")
    .unwrap()
    .expect("a line on stdout");
    let uri = PairUri::parse(&printed, now()).expect("a version 2 pairing link");
    Harness {
        child,
        printed,
        uri,
    }
}

async fn exit_code(mut child: Child) -> i32 {
    tokio::time::timeout(Duration::from_secs(60), child.wait())
        .await
        .expect("the harness exits within 60 s")
        .unwrap()
        .code()
        .expect("an exit code")
}

/// The scripted phone's first steps: pairs with the URI and connects over WSS with the token.
async fn phone_connects(uri: &PairUri) -> Connection {
    let PairTrust::Pinned(pin) = uri.trust() else {
        panic!("the harness pins its key");
    };
    let offer = uri.noise().expect("a Noise link");
    let transport = NoiseTransport::new(&uri.address().url(), pin, offer.daemon_key).unwrap();
    let paired = transport
        .pair(&offer.secret, "Scripted phone")
        .await
        .unwrap();
    Connection::open(
        &transport,
        &paired.token,
        Peer {
            name: "scripted-phone".into(),
            version: "0".into(),
        },
    )
    .await
    .unwrap()
}

/// The scripted phone: pairs and connects, finds the queued approval and answers it.
async fn phone_answers(uri: &PairUri, approve: bool) {
    let mut connection = phone_connects(uri).await;
    answer(&mut connection, approve).await;
}

/// Finds the queued approval on `connection` and answers it.
async fn answer(connection: &mut Connection, approve: bool) {
    // Connected first, so an approval queued after this list is announced to this connection.
    let listed = connection
        .call_value("approvals.list", json!({}))
        .await
        .unwrap();
    let id = match listed["approvals"][0]["id"].as_u64() {
        Some(id) => id,
        None => loop {
            let next =
                tokio::time::timeout(Duration::from_secs(30), connection.next_notification())
                    .await
                    .expect("the approval within 30 s")
                    .unwrap();
            if next.method == APPROVAL_REQUESTED {
                break next.params["id"].as_u64().unwrap();
            }
        },
    };
    let responded = connection
        .call_value("approvals.respond", json!({"id": id, "approve": approve}))
        .await
        .unwrap();
    assert_eq!(responded["found"], true, "{responded}");
}

#[tokio::test]
async fn an_approval_from_the_phone_exits_0_and_the_uri_file_matches() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pairing-uri.txt");
    let harness = start(&["--timeout", "120", "--uri-file", file.to_str().unwrap()]).await;
    assert_eq!(harness.uri.address().host(), "127.0.0.1");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap().trim_end(),
        harness.printed
    );
    phone_answers(&harness.uri, true).await;
    assert_eq!(exit_code(harness.child).await, 0);
}

#[tokio::test]
async fn a_denial_from_the_phone_exits_1() {
    let harness = start(&["--timeout", "120"]).await;
    phone_answers(&harness.uri, false).await;
    assert_eq!(exit_code(harness.child).await, 1);
}

/// The harness keeps its secrets in memory, so the cloud state a paired phone may read is never
/// the user's real Imperium Cloud account.
#[tokio::test]
async fn the_phone_sees_no_cloud_account() {
    let harness = start(&["--timeout", "120"]).await;
    let mut connection = phone_connects(&harness.uri).await;
    let status = connection
        .call_value("cloud.status", json!({}))
        .await
        .unwrap();
    assert_eq!(status["signed_in"], false, "{status}");
    answer(&mut connection, true).await;
    assert_eq!(exit_code(harness.child).await, 0);
}

#[tokio::test]
async fn no_answer_within_the_timeout_exits_2() {
    let harness = start(&["--timeout", "1"]).await;
    assert_eq!(exit_code(harness.child).await, 2);
}

#[tokio::test]
async fn bad_arguments_exit_3() {
    let status = Command::new(HARNESS)
        .args(["--timeout", "0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .unwrap();
    assert_eq!(status.code(), Some(3));
}
