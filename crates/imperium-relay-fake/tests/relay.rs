//! Pairing and bound sessions through the fake relay, its refusals, and the tampering relay.

use imperium_relay_fake::{Direction, Endpoint, FakeRelay, Link, Tamper, UnknownAccount};
use imperium_remote_proto::control::{
    Connect, Control, LinkMessage, PushKind, PushRequest, Register, Revoke,
};
use imperium_remote_proto::frame::{CloseReason, Frame, FrameKind, PeerKind, RelayMessage};
use imperium_remote_proto::keys::{
    Addr, NoiseKeypair, PairingProof, PairingSecret, RelaySigningKey,
};
use imperium_remote_proto::limits::PAIRING_TICKET_LIFETIME_SECS;
use imperium_remote_proto::noise::{Channel, Initiator, Mode, NoiseError, Responder};
use imperium_remote_proto::ticket::Ticket;

const CANARY: &[u8] = b"CANARY-7f3a-session-content";

struct Daemon {
    relay_key: RelaySigningKey,
    noise: NoiseKeypair,
    addr: Addr,
    link: Link,
}

fn control(bytes: &[u8]) -> Control {
    match LinkMessage::decode(bytes).unwrap() {
        LinkMessage::Control(control) => *control,
        other => panic!("expected a control message, got {other:?}"),
    }
}

fn challenge(link: &Link) -> [u8; 32] {
    match control(&link.recv().expect("challenge")) {
        Control::Challenge(c) => c,
        other => panic!("expected a challenge, got {other:?}"),
    }
}

fn expect_control(link: &Link, expected: &Control) {
    assert_eq!(&control(&link.recv().expect("an answer")), expected);
}

fn relay() -> FakeRelay {
    let relay = FakeRelay::new("relay.example.test");
    relay.add_account("alice");
    relay.add_account("mallory");
    relay
}

fn register(relay: &FakeRelay, account: &str) -> Daemon {
    let relay_key = RelaySigningKey::generate();
    let link = relay.open(Endpoint::Daemon, account).unwrap();
    let c = challenge(&link);
    link.send(&Control::Register(Register::sign(&relay_key, &c, &relay.host())).encode())
        .unwrap();
    expect_control(&link, &Control::Accepted);
    let addr = Addr::of_daemon(&relay_key.public());
    Daemon {
        relay_key,
        noise: NoiseKeypair::generate(),
        addr,
        link,
    }
}

/// Sends a pairing connect and returns the phone link, or `None` when refused.
fn connect_pairing(
    relay: &FakeRelay,
    account: &str,
    addr: Addr,
    ticket: Ticket,
    proof: PairingProof,
) -> Option<Link> {
    let link = relay.open(Endpoint::Phone, account).unwrap();
    let _ = challenge(&link);
    link.send(&Control::Connect(Connect::pairing(addr, ticket, proof)).encode())
        .unwrap();
    answer(link)
}

fn connect_bound(
    relay: &FakeRelay,
    account: &str,
    phone: &RelaySigningKey,
    addr: Addr,
    ticket: Ticket,
) -> Option<Link> {
    let link = relay.open(Endpoint::Phone, account).unwrap();
    let c = challenge(&link);
    link.send(&Control::Connect(Connect::bound(phone, addr, ticket, &c, &relay.host())).encode())
        .unwrap();
    answer(link)
}

fn answer(link: Link) -> Option<Link> {
    match control(&link.recv().unwrap()) {
        Control::Accepted => Some(link),
        Control::Refused => {
            assert!(link.is_closed());
            None
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn expect_open(daemon: &Daemon, kind: PeerKind) -> u32 {
    match RelayMessage::decode(&daemon.link.recv().expect("open")).unwrap() {
        RelayMessage::Open { peer_id, kind: got } => {
            assert_eq!(got, kind);
            peer_id
        }
        other => panic!("expected open, got {other:?}"),
    }
}

fn send_data(link: &Link, peer_id: u32, message: Vec<u8>) {
    link.send(&RelayMessage::Data { peer_id, message }.encode().unwrap())
        .unwrap();
}

fn recv_data(link: &Link) -> Vec<u8> {
    match RelayMessage::decode(&link.recv().expect("data")).unwrap() {
        RelayMessage::Data { message, .. } => message,
        other => panic!("expected data, got {other:?}"),
    }
}

/// Runs a handshake over the relay; returns (phone channel, daemon channel).
fn handshake(
    daemon: &Daemon,
    phone_link: &Link,
    peer_id: u32,
    phone_noise: &NoiseKeypair,
    mode: Mode<'_>,
) -> (Channel, Channel) {
    let (init, m1) = Initiator::start(
        mode,
        phone_noise,
        &daemon.noise.public(),
        Some(&daemon.addr),
    )
    .unwrap();
    send_data(phone_link, 0, m1);
    let responder = Responder::read(
        mode,
        &daemon.noise,
        Some(&daemon.addr),
        &recv_data(&daemon.link),
    )
    .unwrap();
    let (daemon_channel, m2) = responder.accept().unwrap();
    send_data(&daemon.link, peer_id, m2);
    (init.finish(&recv_data(phone_link)).unwrap(), daemon_channel)
}

fn send_message(from: &mut Channel, link: &Link, peer_id: u32, message: &[u8]) {
    for chunk in from.seal(message).unwrap() {
        send_data(link, peer_id, chunk);
    }
}

fn recv_message(to: &mut Channel, link: &Link) -> Result<Vec<u8>, NoiseError> {
    loop {
        if let Some(message) = to.open(&recv_data(link))? {
            return Ok(message);
        }
    }
}

struct Paired {
    phone_relay: RelaySigningKey,
    phone_noise: NoiseKeypair,
    bound: Ticket,
}

/// Pairs a phone through the relay: QR material, pairing ticket, `IKpsk1`, then the bound
/// ticket sent inside the channel.
fn pair(relay: &FakeRelay, daemon: &Daemon) -> Paired {
    let secret = PairingSecret::generate();
    let (psk, proof) = secret.derive(&daemon.addr);
    let ticket = Ticket::pairing(&daemon.relay_key, &proof, relay.now());

    // The phone derives the same values from the QR code's secret.
    let (phone_psk, phone_proof) =
        PairingSecret::from_bytes(&secret.to_bytes()).derive(&daemon.addr);
    let phone_link = connect_pairing(relay, "alice", daemon.addr, ticket, phone_proof)
        .expect("pairing admitted");
    let peer_id = expect_open(daemon, PeerKind::Pairing);
    let phone_noise = NoiseKeypair::generate();
    let (mut phone, mut daemon_side) = handshake(
        daemon,
        &phone_link,
        peer_id,
        &phone_noise,
        Mode::Pairing(&phone_psk),
    );
    assert!(daemon_side.remote_static().ct_eq(&phone_noise.public()));
    drop(psk);

    // The phone sends its relay key; the daemon answers with a bound ticket.
    let phone_relay = RelaySigningKey::generate();
    send_message(&mut phone, &phone_link, 0, &phone_relay.public().to_bytes());
    let key_bytes: [u8; 32] = recv_message(&mut daemon_side, &daemon.link)
        .unwrap()
        .try_into()
        .unwrap();
    let phone_key = imperium_remote_proto::keys::RelayPublicKey::from_bytes(&key_bytes).unwrap();
    let bound = Ticket::bound(&daemon.relay_key, phone_key, relay.now() + 30 * 24 * 3600);
    send_message(&mut daemon_side, &daemon.link, peer_id, &bound.encode());
    let received = Ticket::decode(&recv_message(&mut phone, &phone_link).unwrap()).unwrap();
    assert_eq!(received, bound);
    // The pairing peer ends; the daemon sees it close.
    drop(phone_link);
    assert!(matches!(
        RelayMessage::decode(&daemon.link.recv().unwrap()).unwrap(),
        RelayMessage::Close { .. }
    ));
    Paired {
        phone_relay,
        phone_noise,
        bound,
    }
}

#[test]
fn pairing_then_bound_session_through_the_relay() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let paired = pair(&relay, &daemon);

    let link = connect_bound(
        &relay,
        "alice",
        &paired.phone_relay,
        daemon.addr,
        paired.bound.clone(),
    )
    .expect("bound admitted");
    let peer_id = expect_open(&daemon, PeerKind::Bound);
    let (mut phone, mut daemon_side) =
        handshake(&daemon, &link, peer_id, &paired.phone_noise, Mode::Bound);
    assert!(
        daemon_side
            .remote_static()
            .ct_eq(&paired.phone_noise.public())
    );

    let big: Vec<u8> = CANARY.iter().copied().cycle().take(200_000).collect();
    send_message(&mut phone, &link, 0, &big);
    assert_eq!(recv_message(&mut daemon_side, &daemon.link).unwrap(), big);
    send_message(&mut daemon_side, &daemon.link, peer_id, CANARY);
    assert_eq!(recv_message(&mut phone, &link).unwrap(), CANARY);

    // The relay never saw the canary or any key material in clear.
    for bytes in relay.recorded() {
        assert!(!bytes.windows(CANARY.len()).any(|w| w == CANARY));
        assert!(
            !bytes
                .windows(32)
                .any(|w| w == paired.phone_noise.private_bytes().as_slice())
        );
    }
}

#[test]
fn unknown_account_is_refused() {
    let relay = relay();
    assert!(matches!(
        relay.open(Endpoint::Phone, "nobody"),
        Err(UnknownAccount)
    ));
}

#[test]
fn a_pairing_ticket_admits_one_connection() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let (_, proof) = PairingSecret::generate().derive(&daemon.addr);
    let ticket = Ticket::pairing(&daemon.relay_key, &proof, relay.now());
    let first = connect_pairing(
        &relay,
        "alice",
        daemon.addr,
        ticket.clone(),
        PairingProof::from_bytes(&proof.to_bytes()),
    );
    assert!(first.is_some());
    assert!(connect_pairing(&relay, "alice", daemon.addr, ticket, proof).is_none());
}

#[test]
fn a_pairing_ticket_needs_its_proof() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let (_, proof) = PairingSecret::generate().derive(&daemon.addr);
    let (_, wrong) = PairingSecret::generate().derive(&daemon.addr);
    let ticket = Ticket::pairing(&daemon.relay_key, &proof, relay.now());
    assert!(connect_pairing(&relay, "alice", daemon.addr, ticket.clone(), wrong).is_none());
    // A refused attempt does not consume the ticket.
    assert!(connect_pairing(&relay, "alice", daemon.addr, ticket, proof).is_some());
    assert!(daemon.link.recv().is_some());
}

#[test]
fn another_account_cannot_reach_the_daemon_even_with_a_ticket() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let (_, proof) = PairingSecret::generate().derive(&daemon.addr);
    let ticket = Ticket::pairing(&daemon.relay_key, &proof, relay.now());
    assert!(connect_pairing(&relay, "mallory", daemon.addr, ticket, proof).is_none());
    assert!(daemon.link.recv().is_none(), "nothing reached the daemon");
}

#[test]
fn expired_and_forged_tickets_are_refused() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let (_, proof) = PairingSecret::generate().derive(&daemon.addr);
    let expired = Ticket::pairing(
        &daemon.relay_key,
        &proof,
        relay.now() - PAIRING_TICKET_LIFETIME_SECS,
    );
    assert!(
        connect_pairing(
            &relay,
            "alice",
            daemon.addr,
            expired,
            PairingProof::from_bytes(&proof.to_bytes())
        )
        .is_none()
    );

    let attacker = RelaySigningKey::generate();
    let phone = RelaySigningKey::generate();
    let mut forged_bytes = Ticket::bound(&attacker, phone.public(), relay.now() + 60).encode();
    forged_bytes[1..17].copy_from_slice(&daemon.addr.0);
    let forged = Ticket::decode(&forged_bytes).unwrap();
    assert!(connect_bound(&relay, "alice", &phone, daemon.addr, forged).is_none());
    assert!(daemon.link.recv().is_none());
}

#[test]
fn a_revoked_phone_is_closed_and_refused() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let paired = pair(&relay, &daemon);
    let link = connect_bound(
        &relay,
        "alice",
        &paired.phone_relay,
        daemon.addr,
        paired.bound.clone(),
    )
    .unwrap();
    let peer_id = expect_open(&daemon, PeerKind::Bound);

    let revoke = Revoke::sign(&daemon.relay_key, paired.phone_relay.public(), relay.now());
    daemon.link.send(&Control::Revoke(revoke).encode()).unwrap();
    assert_eq!(
        RelayMessage::decode(&link.recv().unwrap()).unwrap(),
        RelayMessage::Close {
            peer_id,
            reason: CloseReason::Revoked
        }
    );
    assert!(link.is_closed());
    assert!(
        connect_bound(
            &relay,
            "alice",
            &paired.phone_relay,
            daemon.addr,
            paired.bound
        )
        .is_none()
    );
}

#[test]
fn a_revocation_signed_by_another_key_is_refused() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let paired = pair(&relay, &daemon);
    let forged = Revoke::sign(
        &RelaySigningKey::generate(),
        paired.phone_relay.public(),
        relay.now(),
    );
    daemon.link.send(&Control::Revoke(forged).encode()).unwrap();
    assert!(daemon.link.is_closed());
}

#[test]
fn a_daemon_key_cannot_move_to_another_account() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let link = relay.open(Endpoint::Daemon, "mallory").unwrap();
    let c = challenge(&link);
    link.send(&Control::Register(Register::sign(&daemon.relay_key, &c, &relay.host())).encode())
        .unwrap();
    expect_control(&link, &Control::Refused);
    assert!(link.is_closed());
}

#[test]
fn a_registration_for_another_challenge_or_host_is_refused() {
    let relay = relay();
    let key = RelaySigningKey::generate();
    let link = relay.open(Endpoint::Daemon, "alice").unwrap();
    let _ = challenge(&link);
    link.send(&Control::Register(Register::sign(&key, &[0; 32], &relay.host())).encode())
        .unwrap();
    expect_control(&link, &Control::Refused);

    let link = relay.open(Endpoint::Daemon, "alice").unwrap();
    let c = challenge(&link);
    let other_host = imperium_remote_proto::control::RelayHost::new("evil.example.test").unwrap();
    link.send(&Control::Register(Register::sign(&key, &c, &other_host)).encode())
        .unwrap();
    expect_control(&link, &Control::Refused);
}

#[test]
fn a_phone_cannot_address_another_peer() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let paired = pair(&relay, &daemon);
    let link = connect_bound(
        &relay,
        "alice",
        &paired.phone_relay,
        daemon.addr,
        paired.bound,
    )
    .unwrap();
    let peer_id = expect_open(&daemon, PeerKind::Bound);
    send_data(&link, 999, vec![1, 2, 3]);
    match RelayMessage::decode(&daemon.link.recv().unwrap()).unwrap() {
        RelayMessage::Data { peer_id: got, .. } => assert_eq!(got, peer_id),
        other => panic!("{other:?}"),
    }
    // A phone may not send open or push frames.
    link.send(
        &RelayMessage::Open {
            peer_id: 1,
            kind: PeerKind::Bound,
        }
        .encode()
        .unwrap(),
    )
    .unwrap();
    assert!(link.is_closed());
}

#[test]
fn push_requests_need_the_daemon_signature() {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let ok = PushRequest::sign(
        &daemon.relay_key,
        [1; 16],
        PushKind::Alert,
        [2; 16],
        vec![3; 40],
    )
    .unwrap();
    daemon
        .link
        .send(&RelayMessage::Push(ok.clone()).encode().unwrap())
        .unwrap();
    assert_eq!(relay.pushes(), vec![ok]);
    let forged = PushRequest::sign(
        &RelaySigningKey::generate(),
        [1; 16],
        PushKind::Alert,
        [2; 16],
        Vec::new(),
    )
    .unwrap();
    daemon
        .link
        .send(&RelayMessage::Push(forged).encode().unwrap())
        .unwrap();
    assert_eq!(relay.pushes().len(), 1);
    assert!(daemon.link.is_closed());
}

#[test]
fn malformed_input_closes_the_link_without_panicking() {
    let relay = relay();
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    for len in 0..400usize {
        let link = relay
            .open(
                if len % 2 == 0 {
                    Endpoint::Daemon
                } else {
                    Endpoint::Phone
                },
                "alice",
            )
            .unwrap();
        let _ = challenge(&link);
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect();
        link.send(&bytes).unwrap();
        assert!(
            link.is_closed(),
            "random bytes of length {len} were accepted"
        );
    }
    // An oversize frame is refused too.
    let daemon = register(&relay, "alice");
    let mut big = Frame::new(FrameKind::Data, 1, vec![0; 65_535])
        .unwrap()
        .encode();
    big.push(0);
    daemon.link.send(&big).unwrap();
    assert!(daemon.link.is_closed());
}

/// Every message waiting on `link`, decrypted in order; the first failure ends the drain.
fn drain(to: &mut Channel, link: &Link) -> Result<Vec<Vec<u8>>, NoiseError> {
    let mut out = Vec::new();
    while let Some(bytes) = link.recv() {
        match RelayMessage::decode(&bytes).unwrap() {
            RelayMessage::Data { message, .. } => {
                if let Some(message) = to.open(&message)? {
                    out.push(message);
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    Ok(out)
}

type Received = Result<Vec<Vec<u8>>, NoiseError>;

/// Three messages each way through a relay with `tamper` set; what (daemon, phone) received.
fn tampered_session(tamper: Tamper) -> (Received, Received) {
    let relay = relay();
    let daemon = register(&relay, "alice");
    let paired = pair(&relay, &daemon);
    let link = connect_bound(
        &relay,
        "alice",
        &paired.phone_relay,
        daemon.addr,
        paired.bound,
    )
    .unwrap();
    let peer_id = expect_open(&daemon, PeerKind::Bound);
    let (mut phone, mut daemon_side) =
        handshake(&daemon, &link, peer_id, &paired.phone_noise, Mode::Bound);
    relay.set_tamper(tamper);
    for i in 0..3u8 {
        send_message(&mut phone, &link, 0, &[i; 10]);
        send_message(&mut daemon_side, &daemon.link, peer_id, &[i; 10]);
    }
    (
        drain(&mut daemon_side, &daemon.link),
        drain(&mut phone, &link),
    )
}

#[test]
fn a_faithful_relay_delivers_everything() {
    let expected: Vec<Vec<u8>> = (0..3u8).map(|i| vec![i; 10]).collect();
    let (daemon, phone) = tampered_session(Tamper::None);
    assert_eq!(daemon.unwrap(), expected);
    assert_eq!(phone.unwrap(), expected);
}

#[test]
fn a_tampering_relay_causes_an_integrity_failure() {
    for direction in [Direction::PhoneToDaemon, Direction::DaemonToPhone] {
        for tamper in [
            Tamper::Flip(direction, 1),
            Tamper::Drop(direction, 1),
            Tamper::Replay(direction, 1),
            Tamper::Swap(direction, 0),
        ] {
            let (daemon, phone) = tampered_session(tamper);
            let (hit, clean) = match direction {
                Direction::PhoneToDaemon => (daemon, phone),
                Direction::DaemonToPhone => (phone, daemon),
            };
            assert_eq!(hit, Err(NoiseError::Integrity), "{tamper:?}");
            assert_eq!(clean.unwrap().len(), 3, "{tamper:?}");
        }
    }
}

#[test]
fn a_computer_connects_with_its_pool_ticket_and_the_relay_sees_no_content() {
    let relay = FakeRelay::new("relay.example.test");
    relay.add_account("alice");
    let daemon = register(&relay, "alice");
    let computer = RelaySigningKey::generate();
    let ticket = Ticket::pool(&daemon.relay_key, computer.public(), relay.now());
    let connect = |endpoint, account| {
        let link = relay.open(endpoint, account).unwrap();
        let c = challenge(&link);
        let message = Connect::computer(&computer, daemon.addr, ticket.clone(), &c, &relay.host());
        link.send(&Control::Connect(message).encode()).unwrap();
        control(&link.recv().unwrap())
    };
    assert_eq!(connect(Endpoint::Phone, "alice"), Control::Refused);
    assert_eq!(connect(Endpoint::Computer, "alice"), Control::Accepted);
    expect_open(&daemon.link, PeerKind::Computer);
    relay.set_pool_capped(true);
    assert_eq!(connect(Endpoint::Computer, "alice"), Control::PoolCapped);
}
