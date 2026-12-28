//! Published test vectors (`tests/vectors/v1.txt`): the relay address, the HKDF outputs, the
//! prologues, and every signed message as the protocol really encodes it (registration, bound
//! connect, both tickets, revocation and push), each with its signed bytes, its signature and
//! its full encoding, all from fixed inputs. Another implementation of the protocol must
//! reproduce every line.
//!
//! The signed fields are rebuilt here by hand from the documented layouts and checked against
//! the crate's signatures, so a change to an encoding fails this test even before the vectors.
//!
//! `v1.txt` is written only by `tests/vectors/gen.mjs`, an independent Node implementation of
//! the layouts; this test never writes it, so the crate cannot publish vectors that only it
//! agrees with. After a deliberate protocol change, update both, regenerate from the repository
//! root with `node crates/imperium-remote-proto/tests/vectors/gen.mjs > crates/imperium-remote-proto/tests/vectors/v1.txt`,
//! and bump `PROTOCOL_VERSION`.

use imperium_remote_proto::control::{
    Connect, Control, PushKind, PushRequest, Register, RelayHost, Revoke,
};
use imperium_remote_proto::frame::PeerKind;
use imperium_remote_proto::keys::{Addr, PairingSecret, RelayPublicKey, RelaySigningKey};
use imperium_remote_proto::noise::prologue;
use imperium_remote_proto::sign::{self, SignatureType};
use imperium_remote_proto::ticket::Ticket;

const CHALLENGE: [u8; 32] = [0x66; 32];
const NONCE: [u8; 32] = [0x77; 32];
const HOST: &str = "relay.example.test";
const PAIRING_NOT_AFTER: u64 = 1_800_000_300;
const PAIRING_TICKET_ID: [u8; 16] = [0x44; 16];
const BOUND_NOT_AFTER: u64 = 1_802_592_000;
const BOUND_TICKET_ID: [u8; 16] = [0x55; 16];
const REVOKE_ISSUED_AT: u64 = 1_800_000_000;
const PUSH_HANDLE: [u8; 16] = [0x88; 16];
const PUSH_OPAQUE_ID: [u8; 16] = [0x99; 16];
const PUSH_SEALED: [u8; 3] = [0xaa, 0xbb, 0xcc];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// `challenge (32) || nonce (32) || host length (u8) || host || addr (16)`.
fn challenge_fields(addr: &Addr) -> Vec<u8> {
    let host_len = [u8::try_from(HOST.len()).unwrap()];
    cat(&[&CHALLENGE, &NONCE, &host_len, HOST.as_bytes(), &addr.0])
}

/// Checks that `signature` is `key`'s signature of type `ty` over `fields`, and returns the three
/// published lines: the exact signed bytes, the signature and the encoding.
fn signed(
    lines: &mut Vec<(String, String)>,
    name: &str,
    key: &RelayPublicKey,
    ty: SignatureType,
    fields: &[u8],
    signature: &[u8; 64],
    encoding: &[u8],
) {
    assert!(
        sign::verify(key, ty, fields, signature),
        "{name}: the hand-built fields are not what the crate signs"
    );
    lines.push((format!("{name}_signed"), hex(&ty.message(fields))));
    lines.push((format!("signature_{}", ty.label()), hex(signature)));
    lines.push((format!("{name}_encoding"), hex(encoding)));
}

fn vectors() -> String {
    let daemon = RelaySigningKey::from_seed(&[0x11; 32]);
    let phone = RelaySigningKey::from_seed(&[0x22; 32]);
    let addr = Addr::of_daemon(&daemon.public());
    let secret = PairingSecret::from_bytes(&[0x33; 32]);
    let (psk, proof) = secret.derive(&addr);
    let psk_direct = secret.derive_direct();
    let host = RelayHost::new(HOST).unwrap();
    assert_eq!(host.as_str(), HOST);

    let mut lines: Vec<(String, String)> = [
        ("daemon_relay_seed", hex(&[0x11; 32])),
        ("daemon_relay_public", hex(&daemon.public().to_bytes())),
        ("phone_relay_seed", hex(&[0x22; 32])),
        ("phone_relay_public", hex(&phone.public().to_bytes())),
        ("addr", hex(&addr.0)),
        ("pairing_secret", hex(&[0x33; 32])),
        ("psk", hex(psk.to_bytes().as_slice())),
        ("pairing_proof", hex(proof.to_bytes().as_slice())),
        ("pairing_proof_sha256", hex(&proof.hash())),
        ("psk_direct", hex(psk_direct.to_bytes().as_slice())),
        (
            "prologue_pairing",
            hex(&prologue(Some(&addr), PeerKind::Pairing)),
        ),
        (
            "prologue_bound",
            hex(&prologue(Some(&addr), PeerKind::Bound)),
        ),
        (
            "prologue_pairing_direct",
            hex(&prologue(None, PeerKind::Pairing)),
        ),
        (
            "prologue_bound_direct",
            hex(&prologue(None, PeerKind::Bound)),
        ),
        ("relay_host", hex(HOST.as_bytes())),
        ("challenge", hex(&CHALLENGE)),
        ("nonce", hex(&NONCE)),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect();

    // Registration: the daemon answers the challenge.
    let register = Register::sign_with_nonce(&daemon, &CHALLENGE, &host, NONCE);
    signed(
        &mut lines,
        "register",
        &daemon.public(),
        SignatureType::Register,
        &challenge_fields(&addr),
        register.signature(),
        &Control::Register(register.clone()).encode(),
    );

    // Pairing ticket: addr || SHA-256(proof) || not_after (u64) || ticket_id.
    let pairing = Ticket::pairing_with_id(&daemon, &proof, PAIRING_NOT_AFTER, PAIRING_TICKET_ID);
    signed(
        &mut lines,
        "ticket_pairing",
        &daemon.public(),
        SignatureType::TicketPairing,
        &cat(&[
            &addr.0,
            &proof.hash(),
            &PAIRING_NOT_AFTER.to_be_bytes(),
            &PAIRING_TICKET_ID,
        ]),
        pairing.signature(),
        &pairing.encode(),
    );

    // Bound ticket: addr || phone relay key || not_after (u64) || ticket_id.
    let bound = Ticket::bound_with_id(&daemon, phone.public(), BOUND_NOT_AFTER, BOUND_TICKET_ID);
    signed(
        &mut lines,
        "ticket_bound",
        &daemon.public(),
        SignatureType::TicketBound,
        &cat(&[
            &addr.0,
            &phone.public().to_bytes(),
            &BOUND_NOT_AFTER.to_be_bytes(),
            &BOUND_TICKET_ID,
        ]),
        bound.signature(),
        &bound.encode(),
    );

    // Bound connect: the phone signs the challenge for the daemon's address.
    let connect = Connect::bound_with_nonce(&phone, addr, bound, &CHALLENGE, &host, NONCE);
    let imperium_remote_proto::control::ConnectAuth::Bound { signature, .. } = &connect.auth else {
        unreachable!("a bound connect")
    };
    signed(
        &mut lines,
        "connect_bound",
        &phone.public(),
        SignatureType::Connect,
        &challenge_fields(&addr),
        signature,
        &Control::Connect(connect.clone()).encode(),
    );

    // Pairing connect: no signature, the proof instead.
    let connect_pairing = Connect::pairing(addr, pairing, proof);
    lines.push((
        "connect_pairing_encoding".to_owned(),
        hex(&Control::Connect(connect_pairing).encode()),
    ));

    // Revocation: addr || phone relay key || issued_at (u64).
    let revoke = Revoke::sign(&daemon, phone.public(), REVOKE_ISSUED_AT);
    signed(
        &mut lines,
        "revoke",
        &daemon.public(),
        SignatureType::Revoke,
        &cat(&[
            &addr.0,
            &phone.public().to_bytes(),
            &REVOKE_ISSUED_AT.to_be_bytes(),
        ]),
        revoke.signature(),
        &Control::Revoke(revoke.clone()).encode(),
    );

    // Push: addr || handle || kind (u8) || opaque_id || sealed length (u16) || sealed. The
    // encoding is the `push` frame body.
    let push = PushRequest::sign(
        &daemon,
        PUSH_HANDLE,
        PushKind::Alert,
        PUSH_OPAQUE_ID,
        PUSH_SEALED.to_vec(),
    )
    .unwrap();
    let sealed_len = u16::try_from(PUSH_SEALED.len()).unwrap().to_be_bytes();
    signed(
        &mut lines,
        "push",
        &daemon.public(),
        SignatureType::Push,
        &cat(&[
            &addr.0,
            &PUSH_HANDLE,
            &[PushKind::Alert as u8],
            &PUSH_OPAQUE_ID,
            &sealed_len,
            &PUSH_SEALED,
        ]),
        push.signature(),
        &push.encode(),
    );

    let pool = sign::sign(&daemon, SignatureType::PoolDecision, b"pool-decision");
    lines.push(("signature_pool-decision".into(), hex(&pool)));

    for ty in SignatureType::ALL {
        let name = format!("signature_{}", ty.label());
        assert!(
            lines.iter().any(|(line, _)| *line == name),
            "no vector for {ty:?}"
        );
    }

    let mut out = String::new();
    for (name, value) in lines {
        out.push_str(&format!("{name} = {value}\n"));
    }
    out
}

#[test]
fn published_vectors_match() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/v1.txt");
    let computed = vectors();
    let published = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    assert_eq!(computed, published);
}

#[test]
fn push_registration_messages_have_fixed_bytes() {
    use imperium_remote_proto::control::PushPlatform;
    let mut registered = vec![0x17];
    registered.extend([7; 16]);
    let mut unregister = vec![0x18];
    unregister.extend([7; 16]);
    for (message, bytes) in [
        (
            Control::PushRegister {
                platform: PushPlatform::Fcm,
                token: b"abc".to_vec(),
            },
            vec![0x16, 2, 0, 3, b'a', b'b', b'c'],
        ),
        (Control::PushRegistered { handle: [7; 16] }, registered),
        (Control::PushUnregister { handle: [7; 16] }, unregister),
    ] {
        assert_eq!(message.encode(), bytes);
        let decoded = imperium_remote_proto::control::LinkMessage::decode(&bytes).unwrap();
        assert_eq!(decoded.encode(), bytes);
    }
    for bad in [&[0x16, 3, 0, 1, 1][..], &[0x16, 1, 0, 0], &[0x17, 1]] {
        assert!(imperium_remote_proto::control::LinkMessage::decode(bad).is_err());
    }
}
