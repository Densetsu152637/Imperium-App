//! Pool connect vectors: what the computer endpoint accepts and refuses.

use imperium_remote_proto::control::{Connect, Control, LinkMessage, RelayHost};
use imperium_remote_proto::frame::PeerKind;
use imperium_remote_proto::keys::{Addr, RelaySigningKey};
use imperium_remote_proto::ticket::Ticket;

const NOW: u64 = 1_800_000_000;

fn host() -> RelayHost {
    RelayHost::new("relay.example.test").expect("host")
}

#[test]
fn only_the_named_computer_may_use_a_pool_ticket_and_only_in_its_direction() {
    let (a, b, phone) = (
        RelaySigningKey::generate(),
        RelaySigningKey::generate(),
        RelaySigningKey::generate(),
    );
    let challenge = [7; 32];
    let to_b = Ticket::pool(&b, a.public(), NOW);
    let addr_b = Addr::of_daemon(&b.public());
    let connect = Connect::computer(&a, addr_b, to_b.clone(), &challenge, &host());
    assert!(connect.is_pool());
    assert_eq!(
        connect.verify(&b.public(), &challenge, &host(), NOW),
        Ok(PeerKind::Computer)
    );

    // The reverse direction: b's ticket does not open a.
    let addr_a = Addr::of_daemon(&a.public());
    let reverse = Connect::computer(&b, addr_a, to_b.clone(), &challenge, &host());
    assert!(
        reverse
            .verify(&a.public(), &challenge, &host(), NOW)
            .is_err()
    );

    // A phone's key, signing either way, does not fit a ticket naming a computer.
    let as_computer = Connect::computer(&phone, addr_b, to_b.clone(), &challenge, &host());
    let as_phone = Connect::bound(&a, addr_b, to_b, &challenge, &host());
    let phone_ticket = Ticket::bound(&b, phone.public(), NOW + 60);
    let phone_link = Connect::computer(&phone, addr_b, phone_ticket, &challenge, &host());
    for refused in [as_computer, as_phone, phone_link] {
        assert!(
            refused
                .verify(&b.public(), &challenge, &host(), NOW)
                .is_err()
        );
    }
}

#[test]
fn the_new_messages_read_back() {
    for control in [Control::PoolCapped, Control::Refused] {
        let read = LinkMessage::decode(&control.encode()).expect("reads");
        assert!(matches!(read, LinkMessage::Control(c) if *c == control));
    }
}
