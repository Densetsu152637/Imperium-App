//! The relay path against the fake relay and a minimal computer: pairing, a bound connect, a
//! reconnect, and the local network first. The phone is given no address of the computer.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use imperium_phone_link::{Duplex, LinkError, Token, Transport};
use imperium_relay_fake::{Endpoint, FakeRelay, Link, Server};
use imperium_remote_client::{
    LanFirst, RelayRoute, RelayTransport, encode_hex, pair_through_relay, relay_url,
};
use imperium_remote_proto::control::{Control, LinkMessage, Register};
use imperium_remote_proto::frame::{CREDIT_WINDOW, RelayMessage};
use imperium_remote_proto::keys::{Addr, NoiseKeypair, PairingSecret, RelaySigningKey};
use imperium_remote_proto::limits::MAX_LARGE_REASSEMBLED;
use imperium_remote_proto::noise::{Channel, Mode, Responder};
use imperium_remote_proto::ticket::Ticket;

const ACCOUNT: &str = "phone-account-key";

async fn next(link: &Link) -> Vec<u8> {
    loop {
        if let Some(bytes) = link.recv() {
            return bytes;
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn grant(link: &Link, peer_id: u32, bytes: u32) {
    let credit = RelayMessage::Credit { peer_id, bytes };
    link.send(&credit.encode().unwrap()).unwrap();
}

/// Echoes each request of a bound phone; pairs a new one.
async fn computer(link: Link, relay: FakeRelay, key: RelaySigningKey, noise: NoiseKeypair) {
    let addr = Addr::of_daemon(&key.public());
    let secret = PairingSecret::from_bytes(&[7; 32]);
    let mut peers: std::collections::HashMap<u32, (bool, Option<Channel>)> = Default::default();
    // What each phone granted, and the parts that wait for it.
    let mut credits: std::collections::HashMap<u32, (usize, VecDeque<Vec<u8>>)> =
        Default::default();
    loop {
        let bytes = next(&link).await;
        let Ok(message) = RelayMessage::decode(&bytes) else {
            continue;
        };
        let send = |peer_id, message| {
            let data = RelayMessage::Data { peer_id, message };
            link.send(&data.encode().unwrap()).unwrap();
        };
        match message {
            RelayMessage::Open { peer_id, kind } => {
                let pairing = format!("{kind:?}") == "Pairing";
                peers.insert(peer_id, (pairing, None));
                grant(&link, peer_id, CREDIT_WINDOW);
            }
            RelayMessage::Credit { peer_id, bytes } => {
                let (credit, waiting) = credits.entry(peer_id).or_default();
                *credit += bytes as usize;
                while waiting.front().is_some_and(|part| part.len() <= *credit) {
                    let part = waiting.pop_front().unwrap();
                    *credit -= part.len();
                    send(peer_id, part);
                }
            }
            RelayMessage::Data { peer_id, message } => {
                grant(&link, peer_id, message.len() as u32);
                let (pairing, channel) = peers.get_mut(&peer_id).unwrap();
                let Some(channel) = channel else {
                    let (psk, _) = secret.derive(&addr);
                    let mode = if *pairing {
                        Mode::Pairing(&psk)
                    } else {
                        Mode::Bound
                    };
                    let responder = Responder::read(mode, &noise, Some(&addr), &message).unwrap();
                    let (new, reply) = responder.accept().unwrap();
                    let mut new = new;
                    new.set_receive_cap(MAX_LARGE_REASSEMBLED);
                    *channel = Some(new);
                    credits.entry(peer_id).or_default().0 -= reply.len();
                    send(peer_id, reply);
                    continue;
                };
                let Some(text) = channel.open(&message).unwrap() else {
                    continue;
                };
                let text = String::from_utf8(text).unwrap();
                let answer = if *pairing {
                    let hello: serde_json::Value = serde_json::from_str(&text).unwrap();
                    let phone = imperium_phone_link::hex_key(hello["relay_key"].as_str().unwrap());
                    let phone =
                        imperium_remote_proto::keys::RelayPublicKey::from_bytes(&phone.unwrap());
                    let ticket = Ticket::bound(&key, phone.unwrap(), relay.now() + 3600);
                    let ticket = encode_hex(&ticket.encode());
                    serde_json::json!({ "device_id": "d1", "ticket": ticket }).to_string()
                } else {
                    text
                };
                let (credit, waiting) = credits.entry(peer_id).or_default();
                waiting.extend(channel.seal(answer.as_bytes()).unwrap());
                while waiting.front().is_some_and(|part| part.len() <= *credit) {
                    let part = waiting.pop_front().unwrap();
                    *credit -= part.len();
                    send(peer_id, part);
                }
            }
            _ => {}
        }
    }
}

#[tokio::test]
async fn the_phone_pairs_and_reconnects_with_only_the_relay() {
    let relay = FakeRelay::new("relay.test");
    relay.add_account(ACCOUNT);
    relay.enforce_credit();
    let server = Server::start(relay.clone()).await.unwrap();
    let key = RelaySigningKey::generate();
    let noise = NoiseKeypair::generate();
    let daemon = noise.public().0;
    let link = relay.open(Endpoint::Daemon, ACCOUNT).unwrap();
    let LinkMessage::Control(challenge) = LinkMessage::decode(&next(&link).await).unwrap() else {
        panic!("no challenge");
    };
    let Control::Challenge(challenge) = *challenge else {
        panic!("no challenge");
    };
    let register = Register::sign(&key, &challenge, &relay.host());
    link.send(&Control::Register(register).encode()).unwrap();
    let addr = Addr::of_daemon(&key.public());
    let (_, proof) = PairingSecret::from_bytes(&[7; 32]).derive(&addr);
    let pairing = Ticket::pairing(&key, &proof, relay.now()).encode();
    tokio::spawn(computer(link, relay.clone(), key, noise));

    let route = || RelayRoute {
        url: server.daemon_url().replace("/v1/daemon", "/v1/connect"),
        host: "relay.test".into(),
        addr: addr.0,
    };
    let phone = RelaySigningKey::generate();
    let seed = phone.to_seed();
    let account = Token::new(ACCOUNT);
    let paired = pair_through_relay(
        &route(),
        &daemon,
        &[7; 32],
        &pairing,
        &account,
        &phone,
        "phone",
    )
    .await
    .unwrap();
    assert_eq!(paired.device_id, "d1");

    let transport = RelayTransport::new(
        route(),
        daemon,
        Token::new(ACCOUNT),
        RelaySigningKey::from_seed(&seed),
        Arc::new(Mutex::new(paired.ticket)),
    );
    for _ in 0..2 {
        let mut link = transport.connect(&paired.token).await.unwrap();
        link.send("approve once".into()).await.unwrap();
        assert_eq!(link.recv().await.unwrap().unwrap(), "approve once");
        // Several windows each way.
        let long = "x".repeat(200 * 1024);
        link.send(long.clone()).await.unwrap();
        assert_eq!(link.recv().await.unwrap().unwrap(), long);
    }

    let stranger = RelayTransport::new(
        route(),
        daemon,
        Token::new("revoked-account"),
        RelaySigningKey::from_seed(&seed),
        Arc::new(Mutex::new(Vec::new())),
    );
    let error = stranger.connect(&paired.token).await.err().unwrap();
    assert!(error.is_retryable(), "a relay refusal must not unpair");
    assert!(!error.to_string().contains("revoked-account"));
}

struct Fixed(Result<&'static str, fn() -> LinkError>);
struct Once(Vec<&'static str>);

impl Duplex for Once {
    fn send(&mut self, _: String) -> BoxFuture<'_, Result<(), LinkError>> {
        Box::pin(async { Ok(()) })
    }
    fn recv(&mut self) -> BoxFuture<'_, Result<Option<String>, LinkError>> {
        Box::pin(async { Ok(self.0.pop().map(str::to_string)) })
    }
}

impl Transport for Fixed {
    fn connect<'a>(&'a self, _: &'a Token) -> BoxFuture<'a, Result<Box<dyn Duplex>, LinkError>> {
        Box::pin(async {
            let frame = self.0.map_err(|error| error())?;
            Ok(Box::new(Once(vec!["{}", frame])) as Box<dyn Duplex>)
        })
    }
}

#[tokio::test]
async fn the_local_network_is_first_and_tickets_stay_below_the_page() {
    let tickets = Arc::new(Mutex::new(Vec::new()));
    let first = |lan: Result<&'static str, fn() -> LinkError>| {
        let seen = Arc::clone(&tickets);
        LanFirst::new(
            Arc::new(Fixed(lan)),
            Arc::new(Fixed(Ok(
                r#"{"method":"relay.ticket","params":{"ticket":"0a0b"}}"#,
            ))),
            Arc::new(move |ticket| seen.lock().unwrap().push(ticket)),
        )
    };
    let token = Token::new("t");
    let lan = first(Ok("lan"));
    let mut link = lan.connect(&token).await.unwrap();
    assert_eq!(link.recv().await.unwrap().unwrap(), "lan");
    let away = first(Err(|| LinkError::Io("unreachable".into())));
    let mut link = away.connect(&token).await.unwrap();
    assert_eq!(link.recv().await.unwrap().unwrap(), "{}");
    assert_eq!(*tickets.lock().unwrap(), [vec![10, 11]]);
    let changed = first(Err(|| LinkError::PinMismatch));
    assert!(matches!(
        changed.connect(&token).await.err(),
        Some(LinkError::PinMismatch)
    ));
    assert!(relay_url("evil.example").is_err());
}
