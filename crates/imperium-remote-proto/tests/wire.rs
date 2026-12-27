//! Round trips, limits and malformed input for frames, control messages, tickets and push
//! requests.

use imperium_remote_proto::DecodeError;
use imperium_remote_proto::control::{
    Connect, ConnectError, Control, LinkMessage, PushKind, PushRequest, Register, RelayHost, Revoke,
};
use imperium_remote_proto::frame::{CloseReason, Frame, FrameKind, PeerKind, RelayMessage};
use imperium_remote_proto::keys::{Addr, PairingSecret, RelaySigningKey};
use imperium_remote_proto::limits::{
    BOUND_TICKET_LIFETIME_SECS, CLOCK_SKEW_SECS, MAX_FRAME_BODY, MAX_FRAME_LEN, MAX_PUSH_SEALED,
    PAIRING_TICKET_ISSUE_SECS, PAIRING_TICKET_LIFETIME_SECS,
};
use imperium_remote_proto::sign::{self, SignatureType};
use imperium_remote_proto::ticket::{Ticket, TicketError};
use proptest::prelude::*;

const NOW: u64 = 1_800_000_000;

fn host() -> RelayHost {
    RelayHost::new("relay.example.test:443").unwrap()
}

fn every_relay_message() -> Vec<RelayMessage> {
    let daemon = RelaySigningKey::generate();
    let push = PushRequest::sign(
        &daemon,
        [1; 16],
        PushKind::Alert,
        [2; 16],
        vec![9; MAX_PUSH_SEALED],
    )
    .unwrap();
    let mut out = vec![
        RelayMessage::Open {
            peer_id: 7,
            kind: PeerKind::Pairing,
        },
        RelayMessage::Open {
            peer_id: 8,
            kind: PeerKind::Bound,
        },
        RelayMessage::Data {
            peer_id: 7,
            message: vec![0xAB; MAX_FRAME_BODY],
        },
        RelayMessage::Credit {
            peer_id: 7,
            bytes: 65_536,
        },
        RelayMessage::Ping { peer_id: 0 },
        RelayMessage::Push(push),
        RelayMessage::Push(
            PushRequest::sign(&daemon, [1; 16], PushKind::Wake, [2; 16], Vec::new()).unwrap(),
        ),
    ];
    for reason in [
        CloseReason::Normal,
        CloseReason::Error,
        CloseReason::Reconnect { after_ms: 1500 },
        CloseReason::FairUse,
        CloseReason::SubscriptionEnded,
        CloseReason::Revoked,
        CloseReason::Integrity,
        CloseReason::Timeout,
    ] {
        out.push(RelayMessage::Close { peer_id: 3, reason });
    }
    out
}

fn every_control_message() -> Vec<Control> {
    let daemon = RelaySigningKey::generate();
    let phone = RelaySigningKey::generate();
    let addr = Addr::of_daemon(&daemon.public());
    let (_, proof) = PairingSecret::generate().derive(&addr);
    let pairing = Ticket::pairing(&daemon, &proof, NOW);
    let bound = Ticket::bound(&daemon, phone.public(), NOW + 60);
    vec![
        Control::Challenge([4; 32]),
        Control::Register(Register::sign(&daemon, &[4; 32], &host())),
        Control::Connect(Connect::pairing(addr, pairing, proof)),
        Control::Connect(Connect::bound(&phone, addr, bound, &[4; 32], &host())),
        Control::Accepted,
        Control::Refused,
        Control::Revoke(Revoke::sign(&daemon, phone.public(), NOW)),
    ]
}

#[test]
fn every_relay_message_round_trips() {
    for message in every_relay_message() {
        let bytes = message.encode().unwrap();
        assert!(bytes.len() <= MAX_FRAME_LEN);
        assert_eq!(RelayMessage::decode(&bytes).unwrap(), message);
        assert_eq!(
            LinkMessage::decode(&bytes).unwrap(),
            LinkMessage::Frame(Frame::decode(&bytes).unwrap())
        );
    }
}

#[test]
fn every_control_message_round_trips() {
    for message in every_control_message() {
        let bytes = message.encode();
        assert_eq!(
            LinkMessage::decode(&bytes).unwrap(),
            LinkMessage::Control(Box::new(message))
        );
    }
}

#[test]
fn oversize_frames_are_refused() {
    assert!(matches!(
        Frame::new(FrameKind::Data, 1, vec![0; MAX_FRAME_BODY + 1]),
        Err(DecodeError::TooLong { .. })
    ));
    let mut bytes = Frame::new(FrameKind::Data, 1, vec![0; MAX_FRAME_BODY])
        .unwrap()
        .encode();
    bytes.push(0);
    assert!(matches!(
        Frame::decode(&bytes),
        Err(DecodeError::TooLong { .. })
    ));
    assert!(matches!(
        LinkMessage::decode(&bytes),
        Err(DecodeError::TooLong { .. })
    ));
    assert!(matches!(
        LinkMessage::decode(&vec![0x10; 1 << 20]),
        Err(DecodeError::TooLong { .. })
    ));
}

#[test]
fn frame_length_must_match_the_body() {
    let bytes = Frame::new(FrameKind::Data, 1, vec![1, 2, 3])
        .unwrap()
        .encode();
    assert_eq!(
        Frame::decode(&bytes[..bytes.len() - 1]),
        Err(DecodeError::Truncated)
    );
    let mut longer = bytes.clone();
    longer.push(4);
    assert_eq!(Frame::decode(&longer), Err(DecodeError::TrailingBytes));
    assert_eq!(Frame::decode(&bytes[..3]), Err(DecodeError::Truncated));
    assert_eq!(Frame::decode(&[]), Err(DecodeError::Truncated));
}

#[test]
fn malformed_bodies_are_refused() {
    let bad = [
        Frame::new(FrameKind::Data, 1, Vec::new()).unwrap(),
        // 1 to 3 are the peer kinds.
        Frame::new(FrameKind::Open, 1, vec![0]).unwrap(),
        Frame::new(FrameKind::Open, 1, vec![4]).unwrap(),
        Frame::new(FrameKind::Open, 1, vec![1, 1]).unwrap(),
        Frame::new(FrameKind::Close, 1, vec![0, 99]).unwrap(),
        Frame::new(FrameKind::Close, 1, vec![0, 2]).unwrap(),
        Frame::new(FrameKind::Credit, 1, vec![0, 0, 0, 0]).unwrap(),
        Frame::new(FrameKind::Credit, 1, vec![0xFF, 0, 0, 0]).unwrap(),
        Frame::new(FrameKind::Ping, 1, vec![0]).unwrap(),
        Frame::new(FrameKind::Push, 1, Vec::new()).unwrap(),
    ];
    for frame in bad {
        assert!(
            RelayMessage::from_frame(&frame).is_err(),
            "{frame:?} was accepted"
        );
    }
    assert!(matches!(
        LinkMessage::decode(&[0x7F]),
        Err(DecodeError::Unknown { .. })
    ));
    assert!(matches!(
        LinkMessage::decode(&[0x13, 0]),
        Err(DecodeError::TrailingBytes)
    ));
}

#[test]
fn sealed_push_over_the_cap_is_refused() {
    let daemon = RelaySigningKey::generate();
    assert!(
        PushRequest::sign(
            &daemon,
            [0; 16],
            PushKind::Alert,
            [0; 16],
            vec![0; MAX_PUSH_SEALED + 1]
        )
        .is_err()
    );
    let ok = PushRequest::sign(
        &daemon,
        [0; 16],
        PushKind::Alert,
        [0; 16],
        vec![0; MAX_PUSH_SEALED],
    )
    .unwrap();
    let mut body = ok.encode();
    // Raise the sealed length field (after addr, handle, kind and id) past the cap.
    body[16 + 16 + 1 + 16] = 0x01;
    body[16 + 16 + 1 + 16 + 1] = 0x01;
    assert!(matches!(
        PushRequest::decode(&body),
        Err(DecodeError::TooLong { .. })
    ));
}

#[test]
fn signed_messages_verify_and_refuse_tampering() {
    let daemon = RelaySigningKey::generate();
    let other = RelaySigningKey::generate();
    let phone = RelaySigningKey::generate();

    let register = Register::sign(&daemon, &[1; 32], &host());
    assert_eq!(
        register.verify(&[1; 32], &host()),
        Some(Addr::of_daemon(&daemon.public()))
    );
    assert_eq!(register.verify(&[2; 32], &host()), None);
    assert_eq!(
        register.verify(&[1; 32], &RelayHost::new("other.test").unwrap()),
        None
    );

    let revoke = Revoke::sign(&daemon, phone.public(), NOW);
    assert!(revoke.verify(&daemon.public()));
    assert!(!revoke.verify(&other.public()));
    let mut tampered = revoke.clone();
    tampered.issued_at += 1;
    assert!(!tampered.verify(&daemon.public()));

    let push = PushRequest::sign(&daemon, [1; 16], PushKind::Alert, [2; 16], vec![3; 10]).unwrap();
    assert!(push.verify(&daemon.public()));
    let mut tampered = push.clone();
    tampered.kind = PushKind::Wake;
    assert!(!tampered.verify(&daemon.public()));
    // The sealed title can change only through the wire (the field is private, so a signed
    // request cannot grow past the limit); a changed byte fails the signature.
    assert_eq!(push.sealed(), &[3; 10]);
    let mut bytes = push.encode();
    let last_sealed = bytes.len() - push.signature().len() - 1;
    bytes[last_sealed] ^= 1;
    let tampered = PushRequest::decode(&bytes).unwrap();
    assert!(!tampered.verify(&daemon.public()));
}

#[test]
fn each_signature_type_is_refused_as_every_other() {
    let key = RelaySigningKey::generate();
    let fields = b"the same fields under every type";
    for signed_as in SignatureType::ALL {
        let signature = sign::sign(&key, signed_as, fields);
        for checked_as in SignatureType::ALL {
            assert_eq!(
                sign::verify(&key.public(), checked_as, fields, &signature),
                signed_as == checked_as,
                "{signed_as:?} checked as {checked_as:?}"
            );
        }
    }
}

#[test]
fn a_pairing_ticket_signature_is_not_a_bound_ticket() {
    let daemon = RelaySigningKey::generate();
    let addr = Addr::of_daemon(&daemon.public());
    let phone = RelaySigningKey::generate();
    // Bound ticket fields have the same shape as pairing fields; swap the kind byte so the
    // pairing signature is presented as a bound ticket for the same 32 bytes.
    let bound = Ticket::bound(&daemon, phone.public(), NOW + 60);
    let mut bytes = bound.encode();
    bytes[0] = 1;
    let as_pairing = Ticket::decode(&bytes).unwrap();
    assert_eq!(
        as_pairing.verify(&daemon.public(), &addr, NOW),
        Err(TicketError::BadSignature)
    );
}

#[test]
fn ticket_checks() {
    let daemon = RelaySigningKey::generate();
    let other = RelaySigningKey::generate();
    let addr = Addr::of_daemon(&daemon.public());
    let phone = RelaySigningKey::generate();
    let (_, proof) = PairingSecret::generate().derive(&addr);

    let pairing = Ticket::pairing(&daemon, &proof, NOW);
    assert_eq!(pairing.not_after, NOW + PAIRING_TICKET_ISSUE_SECS);
    assert_eq!(pairing.verify(&daemon.public(), &addr, NOW), Ok(()));
    // The issuer's minute of margin: a relay clock a minute behind the daemon's still accepts
    // the ticket, and one further behind sees it as too long-lived.
    assert_eq!(pairing.verify(&daemon.public(), &addr, NOW - 60), Ok(()));
    assert_eq!(
        pairing.verify(&daemon.public(), &addr, NOW - 61),
        Err(TicketError::LifetimeTooLong)
    );
    assert_eq!(Ticket::decode(&pairing.encode()).unwrap(), pairing);
    assert_eq!(
        pairing.verify(
            &daemon.public(),
            &addr,
            NOW + PAIRING_TICKET_LIFETIME_SECS + 1
        ),
        Err(TicketError::Expired)
    );
    assert_eq!(
        pairing.verify(&other.public(), &addr, NOW),
        Err(TicketError::WrongAddr)
    );
    let other_addr = Addr::of_daemon(&other.public());
    assert_eq!(
        pairing.verify(&other.public(), &other_addr, NOW),
        Err(TicketError::WrongAddr)
    );

    // A ticket signed by another key but claiming this daemon's address.
    let forged = Ticket::decode(&{
        let mut bytes = Ticket::pairing(&other, &proof, NOW).encode();
        bytes[1..17].copy_from_slice(&addr.0);
        bytes
    })
    .unwrap();
    assert_eq!(
        forged.verify(&daemon.public(), &addr, NOW),
        Err(TicketError::BadSignature)
    );

    let bound = Ticket::bound(&daemon, phone.public(), NOW + BOUND_TICKET_LIFETIME_SECS);
    assert_eq!(bound.verify(&daemon.public(), &addr, NOW), Ok(()));
    let too_long = Ticket::bound(
        &daemon,
        phone.public(),
        NOW + BOUND_TICKET_LIFETIME_SECS + CLOCK_SKEW_SECS + 1,
    );
    assert_eq!(
        too_long.verify(&daemon.public(), &addr, NOW),
        Err(TicketError::LifetimeTooLong)
    );
    let thirty_one_days = Ticket::bound(&daemon, phone.public(), NOW + 31 * 24 * 3600);
    assert_eq!(
        thirty_one_days.verify(&daemon.public(), &addr, NOW),
        Err(TicketError::LifetimeTooLong)
    );
    // A pairing ticket gets its 5 minutes and no clock skew (plan 3.2): the boundary is exact.
    let pairing_at_cap =
        Ticket::pairing_with_id(&daemon, &proof, NOW + PAIRING_TICKET_LIFETIME_SECS, [1; 16]);
    assert_eq!(pairing_at_cap.verify(&daemon.public(), &addr, NOW), Ok(()));
    let pairing_past_cap = Ticket::pairing_with_id(
        &daemon,
        &proof,
        NOW + PAIRING_TICKET_LIFETIME_SECS + 1,
        [2; 16],
    );
    assert_eq!(
        pairing_past_cap.verify(&daemon.public(), &addr, NOW),
        Err(TicketError::LifetimeTooLong)
    );
    let pairing_with_skew = Ticket::pairing_with_id(
        &daemon,
        &proof,
        NOW + PAIRING_TICKET_LIFETIME_SECS + CLOCK_SKEW_SECS,
        [3; 16],
    );
    assert_eq!(
        pairing_with_skew.verify(&daemon.public(), &addr, NOW),
        Err(TicketError::LifetimeTooLong)
    );
    let bound_at_cap = Ticket::bound(
        &daemon,
        phone.public(),
        NOW + BOUND_TICKET_LIFETIME_SECS + CLOCK_SKEW_SECS,
    );
    assert_eq!(bound_at_cap.verify(&daemon.public(), &addr, NOW), Ok(()));
    let long_pairing = Ticket::pairing_with_id(&daemon, &proof, NOW + 3600, [4; 16]);
    assert_eq!(
        long_pairing.verify(&daemon.public(), &addr, NOW),
        Err(TicketError::LifetimeTooLong)
    );

    let mut bytes = bound.encode();
    bytes[40] ^= 1;
    if let Ok(tampered) = Ticket::decode(&bytes) {
        assert_eq!(
            tampered.verify(&daemon.public(), &addr, NOW),
            Err(TicketError::BadSignature)
        );
    }
}

#[test]
fn connect_checks_proof_and_phone_signature() {
    let daemon = RelaySigningKey::generate();
    let addr = Addr::of_daemon(&daemon.public());
    let phone = RelaySigningKey::generate();
    let thief = RelaySigningKey::generate();
    let challenge = [8; 32];
    let (_, proof) = PairingSecret::generate().derive(&addr);
    let (_, wrong_proof) = PairingSecret::generate().derive(&addr);
    let pairing = Ticket::pairing(&daemon, &proof, NOW);
    let bound = Ticket::bound(&daemon, phone.public(), NOW + 60);

    let ok = Connect::pairing(addr, pairing.clone(), proof);
    assert_eq!(
        ok.verify(&daemon.public(), &challenge, &host(), NOW),
        Ok(PeerKind::Pairing)
    );
    let wrong = Connect::pairing(addr, pairing, wrong_proof);
    assert_eq!(
        wrong.verify(&daemon.public(), &challenge, &host(), NOW),
        Err(ConnectError::BadProof)
    );

    let ok = Connect::bound(&phone, addr, bound.clone(), &challenge, &host());
    assert_eq!(
        ok.verify(&daemon.public(), &challenge, &host(), NOW),
        Ok(PeerKind::Bound)
    );
    // Replayed to a later challenge.
    assert_eq!(
        ok.verify(&daemon.public(), &[9; 32], &host(), NOW),
        Err(ConnectError::BadProof)
    );
    // A stolen bound ticket presented with another key.
    let stolen = Connect::bound(&thief, addr, bound.clone(), &challenge, &host());
    assert_eq!(
        stolen.verify(&daemon.public(), &challenge, &host(), NOW),
        Err(ConnectError::BadProof)
    );
    // A bound ticket with a pairing proof.
    let (_, proof) = PairingSecret::generate().derive(&addr);
    let mixed = Connect::pairing(addr, bound, proof);
    assert_eq!(
        mixed.verify(&daemon.public(), &challenge, &host(), NOW),
        Err(ConnectError::BadProof)
    );
}

#[test]
fn relay_host_is_bounded() {
    assert!(RelayHost::new("").is_err());
    assert!(RelayHost::new("has space").is_err());
    assert!(RelayHost::new("a".repeat(254)).is_err());
    assert!(RelayHost::new("a".repeat(253)).is_ok());
    // The length limit applies to the canonical form.
    assert!(RelayHost::new(format!("{}:443", "a".repeat(253))).is_ok());
}

#[test]
fn relay_host_has_one_spelling() {
    for spelling in [
        "relay.example.test",
        "RELAY.Example.Test",
        "relay.example.test.",
        "relay.example.test:443",
        "Relay.Example.Test.:443",
    ] {
        assert_eq!(
            RelayHost::new(spelling).unwrap().as_str(),
            "relay.example.test",
            "{spelling}"
        );
    }
    assert_eq!(
        RelayHost::new("Relay.Example.Test:8443").unwrap().as_str(),
        "relay.example.test:8443"
    );
    assert_eq!(
        RelayHost::new("[2001:DB8::1]:443").unwrap().as_str(),
        "[2001:db8::1]"
    );
    assert_eq!(
        RelayHost::new("[2001:db8::1]:8443").unwrap().as_str(),
        "[2001:db8::1]:8443"
    );
    // IPv6 in its RFC 5952 form whatever the spelling; IPv4 as written.
    for (spelling, canonical) in [
        ("[2001:0DB8:0000:0000:0000:0000:0000:0001]", "[2001:db8::1]"),
        ("[2001:db8:0:0:1:0:0:1]:8443", "[2001:db8::1:0:0:1]:8443"),
        ("[0:0:0:0:0:0:0:1]:443", "[::1]"),
        ("[::FFFF:192.0.2.1]", "[::ffff:192.0.2.1]"),
        ("192.0.2.1", "192.0.2.1"),
        ("192.0.2.1:443", "192.0.2.1"),
        ("192.0.2.1:8443", "192.0.2.1:8443"),
    ] {
        assert_eq!(
            RelayHost::new(spelling).unwrap().as_str(),
            canonical,
            "{spelling}"
        );
    }
    for bad in [
        "[2001:db8::1%eth0]",
        "[2001:db8:::1]",
        "[1.2.3.4]",
        "192.0.2",
        "192.0.2.256",
        "192.000.2.1",
        "01.2.3.4",
        "relay.example.test:",
        "relay.example.test:0",
        "relay.example.test:0443",
        "relay.example.test:65536",
        "relay.example.test:+443",
        "relay.example.test:44a",
        "relay..example.test",
        ".relay.example.test",
        "relay_example.test",
        "relay.example.test:443:443",
        "2001:db8::1",
        "[2001:db8::1",
        "[2001:db8::1]x",
        "[]",
        "[relay]",
        "user@relay.example.test",
        "relay.example.test/path",
    ] {
        assert!(RelayHost::new(bad).is_err(), "{bad}");
    }
    // Two spellings sign the same bytes, so the relay accepts a registration made with either.
    let daemon = RelaySigningKey::generate();
    let register = Register::sign(
        &daemon,
        &[1; 32],
        &RelayHost::new("RELAY.example.test:443").unwrap(),
    );
    assert!(
        register
            .verify(&[1; 32], &RelayHost::new("relay.example.test").unwrap())
            .is_some()
    );
}

#[test]
fn ticket_ids_are_random() {
    let daemon = RelaySigningKey::generate();
    let phone = RelaySigningKey::generate();
    let (_, proof) = PairingSecret::generate().derive(&Addr::of_daemon(&daemon.public()));
    let a = Ticket::pairing(&daemon, &proof, NOW);
    let b = Ticket::pairing(&daemon, &proof, NOW);
    assert_ne!(a.ticket_id, b.ticket_id);
    let c = Ticket::bound(&daemon, phone.public(), NOW + 60);
    let d = Ticket::bound(&daemon, phone.public(), NOW + 60);
    assert_ne!(c.ticket_id, d.ticket_id);
    assert_ne!(a.ticket_id, [0; 16]);
}

#[test]
fn debug_output_never_shows_secrets() {
    let secret = PairingSecret::from_bytes(&[0xAA; 32]);
    let (psk, proof) = secret.derive(&Addr([0; 16]));
    let key = RelaySigningKey::from_seed(&[0xBB; 32]);
    for text in [
        format!("{secret:?}"),
        format!("{psk:?}"),
        format!("{proof:?}"),
        format!("{key:?}"),
    ] {
        assert!(text.contains("redacted"), "{text}");
        assert!(
            !text.contains("aa") && !text.contains("bb") && !text.contains("170"),
            "{text}"
        );
    }
}

fn mutated(valid: Vec<Vec<u8>>) -> impl Strategy<Value = Vec<u8>> {
    (
        0..valid.len(),
        any::<usize>(),
        any::<u8>(),
        0usize..4,
        proptest::collection::vec(any::<u8>(), 0..8),
    )
        .prop_map(move |(which, at, byte, op, extra)| {
            let mut bytes = valid[which].clone();
            let at = at % (bytes.len() + 1);
            match op {
                0 if at < bytes.len() => bytes[at] ^= byte | 1,
                1 => bytes.truncate(at),
                2 => {
                    bytes.splice(at..at, extra);
                }
                _ => bytes.extend(extra),
            };
            bytes
        })
}

fn valid_encodings() -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = every_control_message()
        .iter()
        .map(Control::encode)
        .collect();
    out.extend(every_relay_message().iter().map(|m| m.encode().unwrap()));
    out
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn decoders_never_panic_on_random_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = LinkMessage::decode(&bytes);
        let _ = RelayMessage::decode(&bytes);
        let _ = Ticket::decode(&bytes);
        let _ = PushRequest::decode(&bytes);
    }

    #[test]
    fn decoders_never_panic_on_mutated_messages(bytes in mutated(valid_encodings())) {
        if let Ok(message) = LinkMessage::decode(&bytes) {
            // Whatever decodes re-encodes to the same bytes: there is one encoding per message.
            prop_assert_eq!(message.encode(), bytes.clone());
        }
        let _ = RelayMessage::decode(&bytes);
        if bytes.len() > 1 {
            let _ = Ticket::decode(&bytes[1..]);
            let _ = PushRequest::decode(&bytes[1..]);
        }
    }
}
