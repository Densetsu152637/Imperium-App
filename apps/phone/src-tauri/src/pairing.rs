//! What the user entered to pair, checked before anything is sent, and the real network behind
//! the bridge.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use imperium_phone_link::{
    LinkError, NoiseOffer, NoiseTransport, PairAddress, PairTrust, PairUri, Paired, PinnedTls,
    RelayOffer, SpkiPin, Transport, hex_key,
};
use serde::Deserialize;

use crate::bridge::{BridgeError, Dialer, ErrorKind};
use crate::computers::Computer;

/// The page's `PairingEntry`: the text as typed. It holds the one-time code, so it has no `Debug`.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PairingEntry {
    Link {
        uri: String,
    },
    Manual {
        address: String,
        key: String,
        code: String,
    },
}

/// A checked entry: where the computer is, the key it must hold and the one-time code.
pub struct PairRequest {
    pub address: PairAddress,
    pub pin: SpkiPin,
    pub code: String,
    /// From a version 2 link: pair by Noise keys, with no code.
    pub noise: Option<NoiseOffer>,
    /// From a link of a computer that can also be reached through the relay.
    pub relay: Option<RelayOffer>,
}

impl PairingEntry {
    /// Checks the entry at Unix time `now`. Every way through pins a key.
    pub fn check(self, now: u64) -> Result<PairRequest, BridgeError> {
        let invalid = |message: String| BridgeError::new(ErrorKind::Invalid, message);
        let uri = match self {
            PairingEntry::Link { uri } => {
                PairUri::parse(&uri, now).map_err(|error| invalid(error.to_string()))?
            }
            PairingEntry::Manual { address, key, code } => {
                let pin = SpkiPin::parse(&key)
                    .map_err(|_| invalid("the key is not valid: copy all of it".into()))?;
                PairAddress::parse(&with_scheme(&address))
                    .and_then(|address| {
                        PairUri::new(address, PairTrust::Pinned(pin), &code, u64::MAX)
                    })
                    .map_err(|error| invalid(error.to_string()))?
            }
        };
        match uri.trust() {
            PairTrust::Pinned(pin) => Ok(PairRequest {
                address: uri.address().clone(),
                pin,
                code: uri.code().to_string(),
                noise: uri.noise().cloned(),
                relay: uri.relay().cloned(),
            }),
            PairTrust::System => Err(invalid(
                "this app cannot pair with a link made with --trust system yet: make one without it"
                    .into(),
            )),
        }
    }
}

/// `address` as a `wss://` address: `https://` means the same listener, and no scheme means TLS.
/// Any other scheme stays, and is refused by the parser.
fn with_scheme(address: &str) -> String {
    match address.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => format!("wss://{rest}"),
        Some(_) => address.to_string(),
        None => format!("wss://{address}"),
    }
}

/// Reaches computers over TLS pinned to the paired key.
pub struct PinnedDialer;

impl Dialer for PinnedDialer {
    fn transport(&self, computer: &Computer) -> Result<Arc<dyn Transport>, LinkError> {
        let pin = SpkiPin::parse(&computer.pin)
            .map_err(|error| LinkError::InvalidUrl(error.to_string()))?;
        let Some(daemon) = &computer.daemon_key else {
            return Ok(Arc::new(PinnedTls::new(&computer.url, pin)?));
        };
        // A damaged key never falls back to sending the stored private key as a token.
        let daemon = hex_key(daemon)
            .ok_or_else(|| LinkError::InvalidUrl("the computer's key is damaged".into()))?;
        Ok(Arc::new(NoiseTransport::new(&computer.url, pin, daemon)?))
    }

    fn pair<'a>(
        &'a self,
        request: &'a PairRequest,
        device: &'a str,
    ) -> BoxFuture<'a, Result<Paired, LinkError>> {
        Box::pin(async move {
            if let Some(offer) = &request.noise {
                return NoiseTransport::new(&request.address.url(), request.pin, offer.daemon_key)?
                    .pair(&offer.secret, device)
                    .await;
            }
            PinnedTls::new(&request.address.url(), request.pin)?
                .pair(&request.code, device)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn manual(address: &str, key: &str, code: &str) -> Result<PairRequest, BridgeError> {
        PairingEntry::Manual {
            address: address.into(),
            key: key.into(),
            code: code.into(),
        }
        .check(NOW)
    }

    #[test]
    fn a_link_and_typed_details_give_the_same_request() {
        let key = "ab".repeat(32);
        let link = PairingEntry::Link {
            uri: format!(
                "imperium-pair:1?u=wss://10.0.0.5:7681/rpc&k={key}&c=12345678&e={}",
                NOW + 60
            ),
        }
        .check(NOW)
        .unwrap();
        for address in [
            "10.0.0.5:7681",
            "https://10.0.0.5:7681",
            "wss://10.0.0.5:7681/rpc",
        ] {
            let typed = manual(address, &key, "12345678").unwrap();
            assert_eq!(typed.address, link.address, "{address}");
            assert_eq!(typed.pin, link.pin);
            assert_eq!(typed.code, link.code);
        }
    }

    #[test]
    fn what_cannot_be_pinned_is_refused_without_repeating_it() {
        let key = "ab".repeat(32);
        let system = PairingEntry::Link {
            uri: format!(
                "imperium-pair:1?u=wss://pc.tail1.ts.net/rpc&t=system&c=87654321&e={}",
                NOW + 60
            ),
        };
        let refusals = [
            system.check(NOW),
            manual("http://10.0.0.5", &key, "87654321"),
            manual("10.0.0.5", "87654321", "87654321"),
            manual("10.0.0.5", &key, "8765 4321"),
        ];
        for refusal in refusals {
            let error = refusal.err().expect("refused");
            assert_eq!(error.kind, ErrorKind::Invalid);
            assert!(!error.message.contains("8765"), "{}", error.message);
        }
    }

    #[test]
    fn a_version_2_link_pairs_by_noise_keys() {
        let uri = format!(
            "imperium-pair:2?u=wss://10.0.0.5:7681/noise&k={}&n={}&s={}&e={}",
            "ab".repeat(32),
            "01".repeat(32),
            "02".repeat(32),
            NOW + 60
        );
        let request = PairingEntry::Link { uri }.check(NOW).unwrap();
        assert_eq!(request.noise.unwrap().daemon_key, [1; 32]);
        assert!(request.code.is_empty());
    }
}
