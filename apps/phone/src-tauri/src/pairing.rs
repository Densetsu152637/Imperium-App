//! What the user entered to pair, checked before anything is sent, and the real network behind
//! the bridge.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use imperium_phone_link::{
    LinkError, NoiseOffer, NoiseTransport, PairAddress, PairTrust, PairUri, PairUriError, Paired,
    PinnedTls, RelayOffer, SpkiPin, Transport, hex_key,
};
use serde::Deserialize;

use crate::bridge::{BridgeError, Dialer, ErrorKind};
use crate::computers::Computer;

/// The page's `PairingEntry`: the text as typed or scanned. It holds the pairing secret, so it
/// has no `Debug`.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PairingEntry {
    Link { uri: String },
}

/// A checked entry: where the computer is, the key it must hold and what the Noise handshake
/// needs.
pub struct PairRequest {
    pub address: PairAddress,
    pub pin: SpkiPin,
    pub noise: NoiseOffer,
    /// From a link of a computer that can also be reached through the relay.
    pub relay: Option<RelayOffer>,
}

/// What a version 1 link, or anything that is not a link, is answered with.
const NEEDS_NOISE_LINK: &str = "this app pairs only with the link of `imperium phone pair --qr`: \
                                run it on the computer, then scan or paste the link";

impl PairingEntry {
    /// Checks the entry at Unix time `now`. The only way through pins a key and pairs by Noise.
    pub fn check(self, now: u64) -> Result<PairRequest, BridgeError> {
        let invalid = |message: String| BridgeError::new(ErrorKind::Invalid, message);
        let PairingEntry::Link { uri } = self;
        let older = uri.trim_start().starts_with("imperium-pair:v1");
        let uri = PairUri::parse(&uri, now).map_err(|error| match error {
            PairUriError::NotAPairUri => invalid(NEEDS_NOISE_LINK.into()),
            _ if older => invalid(NEEDS_NOISE_LINK.into()),
            error => invalid(error.to_string()),
        })?;
        let Some(noise) = uri.noise().cloned() else {
            return Err(invalid(NEEDS_NOISE_LINK.into()));
        };
        match uri.trust() {
            PairTrust::Pinned(pin) => Ok(PairRequest {
                address: uri.address().clone(),
                pin,
                noise,
                relay: uri.relay().cloned(),
            }),
            PairTrust::System => Err(invalid(
                "this app cannot pair with a link made with --trust system yet: make one without it"
                    .into(),
            )),
        }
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
            let offer = &request.noise;
            NoiseTransport::new(&request.address.url(), request.pin, offer.daemon_key)?
                .pair(&offer.secret, device)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn check(uri: String) -> Result<PairRequest, BridgeError> {
        PairingEntry::Link { uri }.check(NOW)
    }

    fn noise_link(trust: &str, host: &str) -> String {
        format!(
            "imperium-pair:2?u=wss://{host}:7681/noise&{trust}&n={}&s={}&e={}",
            "01".repeat(32),
            "02".repeat(32),
            NOW + 60
        )
    }

    #[test]
    fn a_version_2_link_pairs_by_noise_keys() {
        let key = format!("k={}", "ab".repeat(32));
        let request = check(noise_link(&key, "10.0.0.5")).unwrap();
        assert_eq!(request.noise.daemon_key, [1; 32]);
        assert_eq!(request.address.host(), "10.0.0.5");
    }

    #[test]
    fn older_links_and_typed_codes_are_refused_with_the_command_to_run() {
        let key = "ab".repeat(32);
        let older = [
            format!(
                "imperium-pair:1?u=wss://10.0.0.5:7681/rpc&k={key}&c=87654321&e={}",
                NOW + 60
            ),
            format!("imperium-pair:v1?host=pc&port=9443&code=87654321&spki={key}"),
            "87654321".to_string(),
            "https://10.0.0.5:7681".to_string(),
        ];
        for text in older {
            let error = check(text).err().expect("refused");
            assert_eq!(error.kind, ErrorKind::Invalid);
            assert!(
                error.message.contains("imperium phone pair --qr"),
                "{}",
                error.message
            );
            assert!(!error.message.contains("8765"), "{}", error.message);
        }
    }

    #[test]
    fn a_system_trust_link_is_refused_without_repeating_its_secret() {
        let error = check(noise_link("t=system", "pc.tail1.ts.net"))
            .err()
            .expect("refused");
        assert_eq!(error.kind, ErrorKind::Invalid);
        assert!(!error.message.contains("0202"), "{}", error.message);
    }
}
