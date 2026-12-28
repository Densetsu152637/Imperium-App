//! The Noise handshakes and the transport channel.

use imperium_remote_proto::frame::PeerKind;
use imperium_remote_proto::keys::{Addr, NoiseKeypair, PairingSecret, Psk, RelaySigningKey};
use imperium_remote_proto::limits::{MAX_CHUNK_PAYLOAD, MAX_REASSEMBLED};
use imperium_remote_proto::noise::{Channel, Initiator, Mode, NoiseError, Responder};
use proptest::prelude::*;

struct Setup {
    daemon: NoiseKeypair,
    phone: NoiseKeypair,
    addr: Addr,
    psk: Psk,
}

fn setup() -> Setup {
    let addr = Addr::of_daemon(&RelaySigningKey::generate().public());
    let (psk, _) = PairingSecret::generate().derive(&addr);
    Setup {
        daemon: NoiseKeypair::generate(),
        phone: NoiseKeypair::generate(),
        addr,
        psk,
    }
}

fn handshake(s: &Setup, mode: Mode<'_>) -> (Channel, Channel) {
    let (init, m1) = Initiator::start(mode, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
    let responder = Responder::read(mode, &s.daemon, Some(&s.addr), &m1).unwrap();
    assert!(responder.remote_static().ct_eq(&s.phone.public()));
    let (daemon_side, m2) = responder.accept().unwrap();
    let phone_side = init.finish(&m2).unwrap();
    assert_eq!(phone_side.handshake_hash(), daemon_side.handshake_hash());
    assert_eq!(phone_side.remote_static(), s.daemon.public());
    (phone_side, daemon_side)
}

fn send(from: &mut Channel, to: &mut Channel, message: &[u8]) -> Vec<u8> {
    let chunks = from.seal(message).unwrap();
    let mut result = None;
    for (i, chunk) in chunks.iter().enumerate() {
        let opened = to.open(chunk).unwrap();
        assert_eq!(opened.is_some(), i == chunks.len() - 1);
        result = opened;
    }
    result.unwrap()
}

#[test]
fn pairing_handshake_round_trip() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Pairing(&s.psk));
    assert_eq!(
        send(&mut phone, &mut daemon, b"{\"jsonrpc\":\"2.0\"}"),
        b"{\"jsonrpc\":\"2.0\"}"
    );
    assert_eq!(send(&mut daemon, &mut phone, b"reply"), b"reply");
    assert_eq!(send(&mut phone, &mut daemon, b""), b"");
}

#[test]
fn bound_handshake_round_trip() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    assert_eq!(send(&mut phone, &mut daemon, b"hello"), b"hello");
    assert_eq!(send(&mut daemon, &mut phone, b"world"), b"world");
}

#[test]
fn keys_survive_storage() {
    let s = setup();
    let restored = NoiseKeypair::from_private(&s.daemon.private_bytes());
    assert_eq!(restored.public(), s.daemon.public());
    let relay = RelaySigningKey::generate();
    assert_eq!(
        RelaySigningKey::from_seed(&relay.to_seed()).public(),
        relay.public()
    );
}

#[test]
fn large_messages_are_chunked_and_reassembled() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let big: Vec<u8> = (0..(3 * MAX_CHUNK_PAYLOAD + 17))
        .map(|i| (i % 251) as u8)
        .collect();
    let chunks = phone.seal(&big).unwrap();
    assert_eq!(chunks.len(), 4);
    let opened: Vec<_> = chunks.iter().map(|c| daemon.open(c).unwrap()).collect();
    assert!(opened[..3].iter().all(Option::is_none));
    assert_eq!(opened[3].as_deref(), Some(big.as_slice()));
    let max = vec![1u8; MAX_REASSEMBLED];
    assert_eq!(send(&mut daemon, &mut phone, &max).len(), MAX_REASSEMBLED);
    assert_eq!(
        phone.seal(&vec![0u8; MAX_REASSEMBLED + 1]),
        Err(NoiseError::TooLarge)
    );
}

#[test]
fn wrong_psk_is_refused_before_any_answer() {
    let s = setup();
    let (other_psk, _) = PairingSecret::generate().derive(&s.addr);
    let (_, m1) = Initiator::start(
        Mode::Pairing(&other_psk),
        &s.phone,
        &s.daemon.public(),
        Some(&s.addr),
    )
    .unwrap();
    assert_eq!(
        Responder::read(Mode::Pairing(&s.psk), &s.daemon, Some(&s.addr), &m1).unwrap_err(),
        NoiseError::Handshake
    );
}

#[test]
fn a_bound_handshake_cannot_pass_as_pairing() {
    let s = setup();
    let (_, m1) =
        Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
    assert!(Responder::read(Mode::Pairing(&s.psk), &s.daemon, Some(&s.addr), &m1).is_err());
    let (_, m1) = Initiator::start(
        Mode::Pairing(&s.psk),
        &s.phone,
        &s.daemon.public(),
        Some(&s.addr),
    )
    .unwrap();
    assert!(Responder::read(Mode::Bound, &s.daemon, Some(&s.addr), &m1).is_err());
}

#[test]
fn wrong_daemon_key_is_refused() {
    let s = setup();
    let impostor = NoiseKeypair::generate();
    for mode in [Mode::Pairing(&s.psk), Mode::Bound] {
        let (_, m1) = Initiator::start(mode, &s.phone, &impostor.public(), Some(&s.addr)).unwrap();
        assert_eq!(
            Responder::read(mode, &s.daemon, Some(&s.addr), &m1).unwrap_err(),
            NoiseError::Handshake
        );
    }
    // A responder that is not the daemon the phone expects cannot answer message 1 either: the
    // phone sent message 1 to the daemon's key, so an impostor cannot read it.
    let (_, m1) =
        Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
    assert!(Responder::read(Mode::Bound, &impostor, Some(&s.addr), &m1).is_err());
}

#[test]
fn mismatched_prologue_fails_the_handshake() {
    let s = setup();
    let other_addr = Addr::of_daemon(&RelaySigningKey::generate().public());
    for mode in [Mode::Pairing(&s.psk), Mode::Bound] {
        let (_, m1) =
            Initiator::start(mode, &s.phone, &s.daemon.public(), Some(&other_addr)).unwrap();
        assert_eq!(
            Responder::read(mode, &s.daemon, Some(&s.addr), &m1).unwrap_err(),
            NoiseError::Handshake
        );
    }
    // Version and kind are in the prologue too.
    let pairing = imperium_remote_proto::noise::prologue(Some(&s.addr), PeerKind::Pairing);
    let bound = imperium_remote_proto::noise::prologue(Some(&s.addr), PeerKind::Bound);
    assert_ne!(pairing, bound);
    assert_eq!(
        &pairing[18..20],
        &imperium_remote_proto::PROTOCOL_VERSION.to_be_bytes()
    );
}

#[test]
fn tampered_handshake_messages_are_refused() {
    let s = setup();
    for mode in [Mode::Pairing(&s.psk), Mode::Bound] {
        let (init, m1) =
            Initiator::start(mode, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
        for i in 0..m1.len() {
            let mut bad = m1.clone();
            bad[i] ^= 0x01;
            assert!(
                Responder::read(mode, &s.daemon, Some(&s.addr), &bad).is_err(),
                "byte {i} of message 1"
            );
        }
        let (_, m2) = Responder::read(mode, &s.daemon, Some(&s.addr), &m1)
            .unwrap()
            .accept()
            .unwrap();
        let mut bad = m2.clone();
        let last = bad.len() - 1;
        bad[last] ^= 0x80;
        assert_eq!(init.finish(&bad).unwrap_err(), NoiseError::Handshake);
    }
}

#[test]
fn replayed_message_one_gives_a_session_the_phone_cannot_finish() {
    // A relay replaying an old message 1 gets a fresh message 2 from the daemon, but the old
    // initiator state is gone, so no session forms; a new initiator never accepts it.
    let s = setup();
    let (_, m1) =
        Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
    let (_, m2_replayed) = Responder::read(Mode::Bound, &s.daemon, Some(&s.addr), &m1)
        .unwrap()
        .accept()
        .unwrap();
    let (fresh, _) =
        Initiator::start(Mode::Bound, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
    assert_eq!(
        fresh.finish(&m2_replayed).unwrap_err(),
        NoiseError::Handshake
    );
}

#[test]
fn a_replayed_message_one_never_confirms_the_daemon_side() {
    // A replayed message 1 still yields a responder and a channel, so the daemon must not act
    // on it: the channel stays unconfirmed, because the replayer cannot encrypt to it.
    let s = setup();
    for mode in [Mode::Pairing(&s.psk), Mode::Bound] {
        let (init, m1) =
            Initiator::start(mode, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
        let (mut genuine, m2) = Responder::read(mode, &s.daemon, Some(&s.addr), &m1)
            .unwrap()
            .accept()
            .unwrap();
        let mut phone = init.finish(&m2).unwrap();
        assert!(phone.is_confirmed());
        assert!(!genuine.is_confirmed());
        let first = phone.seal(b"hello").unwrap().remove(0);
        assert_eq!(genuine.open(&first).unwrap().unwrap(), b"hello");
        assert!(genuine.is_confirmed());

        let (mut replayed, _) = Responder::read(mode, &s.daemon, Some(&s.addr), &m1)
            .unwrap()
            .accept()
            .unwrap();
        assert!(!replayed.is_confirmed());
        // The replayer can only resend what it saw, which was sealed for the first session.
        assert_eq!(replayed.open(&first), Err(NoiseError::Integrity));
        assert!(!replayed.is_confirmed());
    }
}

#[test]
fn lan_only_pairing_needs_no_relay_address() {
    // A QR with no relay fields: the pairing secret alone gives the PSK, and both ends run the
    // direct prologue. Later connections on the LAN use IK with the direct prologue too.
    let secret = PairingSecret::generate();
    let daemon = NoiseKeypair::generate();
    let phone = NoiseKeypair::generate();
    let daemon_psk = secret.derive_direct();
    let phone_psk = PairingSecret::from_bytes(&secret.to_bytes()).derive_direct();
    let s = Setup {
        daemon,
        phone,
        addr: Addr([0; 16]),
        psk: daemon_psk,
    };
    for (phone_mode, daemon_mode) in [
        (Mode::Pairing(&phone_psk), Mode::Pairing(&s.psk)),
        (Mode::Bound, Mode::Bound),
    ] {
        let (init, m1) = Initiator::start(phone_mode, &s.phone, &s.daemon.public(), None).unwrap();
        let responder = Responder::read(daemon_mode, &s.daemon, None, &m1).unwrap();
        assert!(responder.remote_static().ct_eq(&s.phone.public()));
        let (mut daemon_side, m2) = responder.accept().unwrap();
        let mut phone_side = init.finish(&m2).unwrap();
        assert_eq!(send(&mut phone_side, &mut daemon_side, b"pair"), b"pair");
        assert!(daemon_side.is_confirmed());
        assert_eq!(send(&mut daemon_side, &mut phone_side, b"ok"), b"ok");
    }
}

#[test]
fn direct_and_relay_sessions_do_not_mix() {
    let s = setup();
    let secret = PairingSecret::generate();
    let (relay_psk, _) = secret.derive(&s.addr);
    let direct_psk = secret.derive_direct();
    assert_ne!(*relay_psk.to_bytes(), *direct_psk.to_bytes());
    // A direct message 1 on the relay path, and the reverse, fail.
    for mode in [Mode::Pairing(&direct_psk), Mode::Bound] {
        let (_, m1) = Initiator::start(mode, &s.phone, &s.daemon.public(), None).unwrap();
        assert!(Responder::read(mode, &s.daemon, Some(&s.addr), &m1).is_err());
        let (_, m1) = Initiator::start(mode, &s.phone, &s.daemon.public(), Some(&s.addr)).unwrap();
        assert!(Responder::read(mode, &s.daemon, None, &m1).is_err());
    }
    // The relay-derived PSK does not open a direct pairing.
    let (_, m1) = Initiator::start(
        Mode::Pairing(&relay_psk),
        &s.phone,
        &s.daemon.public(),
        None,
    )
    .unwrap();
    assert!(Responder::read(Mode::Pairing(&direct_psk), &s.daemon, None, &m1).is_err());
    let direct = imperium_remote_proto::noise::prologue(None, PeerKind::Pairing);
    let relay = imperium_remote_proto::noise::prologue(Some(&s.addr), PeerKind::Pairing);
    assert_ne!(direct, relay);
    assert_ne!(
        direct,
        imperium_remote_proto::noise::prologue(None, PeerKind::Bound)
    );
}

#[test]
fn flipped_transport_message_closes_the_channel() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let mut msg = phone.seal(b"approve").unwrap().remove(0);
    msg[5] ^= 0x04;
    assert_eq!(daemon.open(&msg), Err(NoiseError::Integrity));
    assert!(daemon.is_poisoned());
    let next = phone.seal(b"next").unwrap().remove(0);
    assert_eq!(daemon.open(&next), Err(NoiseError::Poisoned));
}

#[test]
fn replayed_transport_message_closes_the_channel() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let msg = phone.seal(b"approve").unwrap().remove(0);
    assert_eq!(daemon.open(&msg).unwrap().unwrap(), b"approve");
    assert_eq!(daemon.open(&msg), Err(NoiseError::Integrity));
    assert!(daemon.is_poisoned());
}

#[test]
fn reordered_or_dropped_transport_messages_close_the_channel() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let first = phone.seal(b"one").unwrap().remove(0);
    let second = phone.seal(b"two").unwrap().remove(0);
    assert_eq!(daemon.open(&second), Err(NoiseError::Integrity));
    assert_eq!(daemon.open(&first), Err(NoiseError::Poisoned));

    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    let _dropped = phone.seal(b"one").unwrap();
    let second = phone.seal(b"two").unwrap().remove(0);
    assert_eq!(daemon.open(&second), Err(NoiseError::Integrity));
}

#[test]
fn a_message_from_another_session_is_refused() {
    let s = setup();
    let (mut phone_a, _) = handshake(&s, Mode::Bound);
    let (_, mut daemon_b) = handshake(&s, Mode::Bound);
    let msg = phone_a.seal(b"cross").unwrap().remove(0);
    assert_eq!(daemon_b.open(&msg), Err(NoiseError::Integrity));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn responder_never_panics_on_random_message_one(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let s = setup();
        prop_assert!(Responder::read(Mode::Bound, &s.daemon, Some(&s.addr), &bytes).is_err());
        prop_assert!(Responder::read(Mode::Pairing(&s.psk), &s.daemon, Some(&s.addr), &bytes).is_err());
    }

    #[test]
    fn channel_never_panics_on_random_transport_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
        let s = setup();
        let (_, mut daemon) = handshake(&s, Mode::Bound);
        prop_assert!(daemon.open(&bytes).is_err());
    }
}

#[test]
fn padded_messages_fill_buckets_and_reassemble_beside_unpadded_ones() {
    let s = setup();
    let (mut phone, mut daemon) = handshake(&s, Mode::Bound);
    phone.set_padding(true);
    let largest = MAX_CHUNK_PAYLOAD - 2;
    for length in [
        0,
        1,
        236,
        237,
        238,
        4096,
        largest,
        largest + 1,
        3 * MAX_CHUNK_PAYLOAD,
    ] {
        let message: Vec<u8> = (0..length).map(|i| (i % 251) as u8).collect();
        let chunks = phone.seal(&message).unwrap();
        for chunk in &chunks {
            assert!(chunk.len() % 256 == 0 || chunk.len() == 65_535, "{length}");
        }
        let opened: Vec<_> = chunks.iter().map(|c| daemon.open(c).unwrap()).collect();
        assert_eq!(opened.last().unwrap().as_deref(), Some(message.as_slice()));
        // The other direction is not padded, and the same session accepts both.
        assert_eq!(send(&mut daemon, &mut phone, &message), message);
    }
    phone.set_padding(false);
    // Flag, one byte and the tag: the unpadded bytes are what they were.
    assert_eq!(phone.seal(b"x").unwrap()[0].len(), 18);
}

#[test]
fn a_transport_message_over_the_frame_limit_closes_the_channel() {
    let s = setup();
    let (_, mut daemon) = handshake(&s, Mode::Bound);
    assert_eq!(daemon.open(&vec![0; 65_536]), Err(NoiseError::TooLarge));
    assert!(daemon.is_poisoned());
}

#[test]
fn plaintext_json_instead_of_a_handshake_is_refused() {
    let s = setup();
    let plaintext = br#"{"jsonrpc":"2.0","id":1,"method":"session.list","params":{}}"#;
    for mode in [Mode::Bound, Mode::Pairing(&s.psk)] {
        assert!(Responder::read(mode, &s.daemon, Some(&s.addr), plaintext).is_err());
    }
}
