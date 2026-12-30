//! The pairing link of a computer, made from what its daemon answers to `phone.pair` with
//! `noise: true`. `imperium phone pair --qr` and the desktop app's panel both make it here; each
//! words the [`PairingError`]s for its own user.
//!
//! The link and the daemon's answer hold the one-time pairing secret: no error here carries
//! either.

use std::net::IpAddr;

use imperium_protocol::ProtocolVersion;
use imperium_protocol::methods::PhonePairResult;
use serde_json::Value;

use crate::pair_uri::{
    NoiseOffer, PairAddress, PairTrust, PairUri, PairUriError, RelayOffer, hex_key,
};
use crate::tls::SpkiPin;

/// The first protocol minor whose daemon reads `phone.pair`'s `scopes`.
pub const SCOPES_MINOR: u32 = 131;

/// Whether a daemon of `protocol` drops the `scopes` of `phone.pair` unread and grants its own
/// default set, which may hold more than the scopes asked for.
pub fn ignores_scopes(protocol: ProtocolVersion) -> bool {
    protocol.major == 0 && protocol.minor < SCOPES_MINOR
}

/// Why there is no pairing link.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PairingError {
    #[error("the address is not one the phone app can use")]
    BadAddress,
    #[error("system trust is only used for *.ts.net addresses")]
    SystemTrustHost,
    #[error("the phone listener is off")]
    ListenerOff,
    #[error("the phone listener does not serve TLS")]
    ListenerNoTls,
    #[error("the phone listener's own address ({url}) is not one a phone can reach")]
    Unreachable {
        /// The listener's own address, as the daemon gave it.
        url: String,
    },
    #[error("there is no key for the phone to pin")]
    NoKey,
    #[error("the daemon sent a key hash that is not valid")]
    BadPin,
    #[error("the daemon did not send the keys a pairing link needs")]
    NoOffer,
    #[error(transparent)]
    Link(#[from] PairUriError),
}

/// Reads an address for the pairing link: `wss://`, or `https://` as `tailscale serve` prints
/// it. With system trust only a `*.ts.net` host is accepted, since the phone would otherwise
/// trust any certificate its platform does. The text is not repeated in an error: it may hold
/// a password.
pub fn pair_address(url: &str, system_trust: bool) -> Result<PairAddress, PairingError> {
    let url = url.trim();
    let address = match url.strip_prefix("https://") {
        Some(rest) => PairAddress::parse(&format!("wss://{rest}")),
        None => PairAddress::parse(url),
    };
    let address = address.map_err(|_| PairingError::BadAddress)?;
    if system_trust && !address.is_tailnet() {
        return Err(PairingError::SystemTrustHost);
    }
    Ok(address)
}

/// The phone listener's own address, for a link made without another one.
fn listener_address(result: &PhonePairResult) -> Result<PairAddress, PairingError> {
    let Some(url) = &result.url else {
        return Err(PairingError::ListenerOff);
    };
    if result.spki_sha256.is_none() {
        return Err(PairingError::ListenerNoTls);
    }
    let address = pair_address(url, false)?;
    let unreachable = address
        .host()
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified());
    if unreachable {
        return Err(PairingError::Unreachable { url: url.clone() });
    }
    Ok(address)
}

/// The Noise keys and the relay a `phone.pair` answer holds beside [`PhonePairResult`].
pub fn pairing_offers(answer: &Value) -> (Option<NoiseOffer>, Option<RelayOffer>) {
    let text = |field: &str| answer.get(field).and_then(Value::as_str);
    let key = |field: &str| text(field).and_then(hex_key);
    let offer = key("noise_key")
        .zip(key("pair_secret"))
        .map(|(daemon_key, secret)| NoiseOffer { daemon_key, secret });
    let relay = text("relay_addr")
        .zip(text("relay_host"))
        .zip(text("relay_ticket"))
        .and_then(|((addr, host), ticket)| RelayOffer::from_text(addr, host, ticket));
    (offer, relay)
}

/// The pairing link for `result`, at Unix time `now`: to `address`, else the phone listener's
/// own, pinning the listener's key unless `system_trust`. With a relay and no listener a phone
/// could use, the link names only the relay.
pub fn pairing_link(
    result: &PhonePairResult,
    address: Option<PairAddress>,
    system_trust: bool,
    offer: Option<NoiseOffer>,
    relay: Option<RelayOffer>,
    now: u64,
) -> Result<String, PairingError> {
    // No listener a phone can use, and the relay reaches this computer: name only the relay.
    // System trust names a proxy's address, so it is never replaced.
    if !system_trust && let (Some(offer), Some(relay)) = (&offer, &relay) {
        let usable = match &address {
            // A saved address is of no use without a listener behind it.
            Some(_) => result.url.is_some() || result.spki_sha256.is_some(),
            None => !matches!(
                listener_address(result),
                Err(PairingError::ListenerOff
                    | PairingError::ListenerNoTls
                    | PairingError::Unreachable { .. })
            ),
        };
        if !usable {
            let expires_at = now.saturating_add(result.pairing.expires_in_s);
            let link = PairUri::new_relay_only(offer.clone(), relay.clone(), expires_at);
            return Ok(link.to_uri());
        }
    }
    let address = match address {
        Some(address) => address,
        None => listener_address(result)?,
    };
    let trust = if system_trust {
        PairTrust::System
    } else {
        let Some(spki) = &result.spki_sha256 else {
            return Err(PairingError::NoKey);
        };
        PairTrust::Pinned(SpkiPin::parse(spki).map_err(|_| PairingError::BadPin)?)
    };
    let expires_at = now.saturating_add(result.pairing.expires_in_s);
    // The app pairs only by Noise keys: there is no link to show without them.
    let Some(offer) = offer else {
        return Err(PairingError::NoOffer);
    };
    let mut link = PairUri::new_noise(address, trust, offer, expires_at)?;
    if let Some(relay) = relay {
        link = link.with_relay(relay);
    }
    Ok(link.to_uri())
}

#[cfg(test)]
mod tests {
    use imperium_protocol::methods::PairingCode;
    use imperium_remote_proto::keys::ADDR_LEN;

    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn answer(url: Option<&str>, tls: bool) -> PhonePairResult {
        PhonePairResult {
            pairing: PairingCode {
                code: "40718253".into(),
                expires_in_s: 120,
            },
            url: url.map(str::to_string),
            fingerprint: None,
            spki_sha256: tls.then(|| "0123456789abcdef".repeat(4)),
        }
    }

    fn offer() -> Option<NoiseOffer> {
        Some(NoiseOffer {
            daemon_key: [1; 32],
            secret: [2; 32],
        })
    }

    #[test]
    fn the_link_holds_the_address_the_secret_and_the_relay() {
        let relay = RelayOffer {
            addr: [3; ADDR_LEN],
            host: "relay.example.net".into(),
            ticket: vec![4, 5],
        };
        let listener = answer(Some("https://192.168.1.5:9443/"), true);
        let link = pairing_link(&listener, None, false, offer(), Some(relay), NOW).unwrap();
        for part in [
            "imperium-pair:2?",
            "192.168.1.5:9443/noise",
            &format!("s={}", "02".repeat(32)),
            "h=relay.example.net",
            "e=1800000120",
        ] {
            assert!(link.contains(part), "{part} in {link}");
        }
    }

    fn relay() -> RelayOffer {
        let key = imperium_remote_proto::keys::RelaySigningKey::from_seed(&[9; 32]);
        let (_, proof) = imperium_remote_proto::keys::PairingSecret::from_bytes(&[2; 32])
            .derive(&imperium_remote_proto::keys::Addr([3; ADDR_LEN]));
        // A fixed ticket id: `Ticket::pairing` draws a random one, so two calls of this helper
        // would differ and the link read back could never equal it.
        let ticket = imperium_remote_proto::ticket::Ticket::pairing_with_id(
            &key,
            &proof,
            NOW + imperium_remote_proto::limits::PAIRING_TICKET_ISSUE_SECS,
            [7; imperium_remote_proto::ticket::TICKET_ID_LEN],
        );
        RelayOffer {
            addr: [3; ADDR_LEN],
            host: "relay.example.net".into(),
            ticket: ticket.encode().to_vec(),
        }
    }

    #[test]
    fn without_a_usable_listener_the_link_names_only_the_relay() {
        let saved = pair_address("wss://pc.example.net", false).unwrap();
        for (result, address) in [
            (answer(None, false), None),
            (answer(None, false), Some(saved)),
            (answer(Some("http://127.0.0.1:7681/"), false), None),
            (answer(Some("https://127.0.0.1:9443/"), true), None),
        ] {
            let link = pairing_link(&result, address, false, offer(), Some(relay()), NOW).unwrap();
            assert!(link.starts_with("imperium-pair:3?n="), "{link}");
            for part in ["&u=", "?u=", "&k=", "&t=", "127.0.0.1", "pc.example.net"] {
                assert!(!link.contains(part), "{part} in {link}");
            }
            let read = PairUri::parse(&link, NOW).unwrap();
            assert!(read.is_relay_only() && read.transport().is_err());
            assert_eq!(read.noise().unwrap().daemon_key, [1; 32]);
            assert_eq!(read.relay().unwrap(), &relay());
            assert_eq!(read.to_uri(), link);
            assert_eq!(PairUri::parse(&link, NOW + 120), Err(PairUriError::Expired));
            // Nothing of a relay-only link may be read as an address or a way to trust one.
            for extra in ["&u=wss://pc", "&k=00", "&t=system", "&c=1"] {
                let spiked = format!("{link}{extra}");
                assert_eq!(
                    PairUri::parse(&spiked, NOW),
                    Err(PairUriError::UnknownParameter)
                );
            }
        }
    }

    #[test]
    fn a_usable_listener_keeps_the_address_and_the_relay_beside_it() {
        let listener = answer(Some("https://192.168.1.5:9443/"), true);
        let link = pairing_link(&listener, None, false, offer(), Some(relay()), NOW).unwrap();
        let read = PairUri::parse(&link, NOW).unwrap();
        assert!(!read.is_relay_only());
        assert_eq!(read.address().host(), "192.168.1.5");
        assert_eq!(read.relay().unwrap(), &relay());
    }

    #[test]
    fn each_way_without_a_link_has_its_own_error() {
        for (url, tls, expected) in [
            (None, true, PairingError::ListenerOff),
            (
                Some("http://127.0.0.1:7681/"),
                false,
                PairingError::ListenerNoTls,
            ),
            (
                Some("https://127.0.0.1:9443/"),
                true,
                PairingError::Unreachable {
                    url: "https://127.0.0.1:9443/".into(),
                },
            ),
        ] {
            let refused = pairing_link(&answer(url, tls), None, false, offer(), None, NOW);
            assert_eq!(refused, Err(expected));
        }
        let address = pair_address("wss://pc.example.net", false).unwrap();
        assert_eq!(
            pairing_link(
                &answer(None, false),
                Some(address.clone()),
                false,
                offer(),
                None,
                NOW
            ),
            Err(PairingError::NoKey)
        );
        assert_eq!(
            pairing_link(&answer(None, true), Some(address), false, None, None, NOW),
            Err(PairingError::NoOffer)
        );
        assert_eq!(
            pair_address("wss://me:hunter2@pc.example.net", false),
            Err(PairingError::BadAddress)
        );
        assert_eq!(
            pair_address("wss://pc.example.net", true),
            Err(PairingError::SystemTrustHost)
        );
    }

    #[test]
    fn the_offers_are_read_from_the_answer() {
        let answer = serde_json::json!({
            "noise_key": "01".repeat(32),
            "pair_secret": "02".repeat(32),
        });
        let (found, relay) = pairing_offers(&answer);
        assert!(found == offer() && relay.is_none());
        let (none, _) = pairing_offers(&serde_json::json!({"noise_key": "01".repeat(32)}));
        assert!(none.is_none());
    }
}
