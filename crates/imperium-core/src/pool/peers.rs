//! `<data>/pool/peers.json`: the paired computers. Each is known by its Noise public key, pinned
//! at pairing, and holds two rights that are set and taken away separately.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use imperium_api::encoding::hex;
use imperium_protocol::methods::PoolRight;
use imperium_remote_proto::keys::{KEY_LEN, NoisePublicKey, RelayPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::pairing::MAX_ADDRESSES;
use super::{PoolError, is_lan, lock};

/// A peer as it was before rights were taken from it, and those rights.
pub(super) type Cleared = (Peer, Vec<PoolRight>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Peer {
    /// [`id_of`] its key.
    pub(super) id: String,
    /// Its Noise public key, in hexadecimal.
    key: String,
    pub(super) name: String,
    /// It may send work to this computer.
    pub(super) serves: bool,
    /// This computer may send work to it.
    pub(super) uses: bool,
    /// The pin of its TLS key, known on the side that connects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tls_pin: Option<String>,
    /// Where it was last known to listen, the newest first, known on the side that connects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) addresses: Vec<SocketAddr>,
    pub(super) paired_at: String,
    /// The public key it signs its answers to permission requests with, in hex, as it told it
    /// over the channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) approval_key: Option<String>,
}

/// How a computer that takes work is reached.
pub(super) struct Reach {
    /// The pin of its TLS key.
    pub(super) tls_pin: String,
    pub(super) addresses: Vec<SocketAddr>,
}

impl Peer {
    pub(super) fn has(&self, right: PoolRight) -> bool {
        match right {
            PoolRight::Serves => self.serves,
            PoolRight::Uses => self.uses,
        }
    }

    /// Its Noise public key; `None` when the record holds none that belongs to its id.
    pub(super) fn noise_key(&self) -> Option<NoisePublicKey> {
        let digits = self.key.as_bytes();
        if digits.len() != 2 * KEY_LEN {
            return None;
        }
        let mut key = [0; KEY_LEN];
        for (byte, pair) in key.iter_mut().zip(digits.as_chunks::<2>().0.iter()) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        let key = NoisePublicKey(key);
        (id_of(&key) == self.id).then_some(key)
    }

    fn set(&mut self, right: PoolRight, on: bool) {
        match right {
            PoolRight::Serves => self.serves = on,
            PoolRight::Uses => self.uses = on,
        }
    }
}

/// The fingerprint a computer is listed under: half of the SHA-256 of its Noise public key.
fn id_of(key: &NoisePublicKey) -> String {
    hex(&Sha256::digest(key.0)[..16])
}

pub(super) struct Peers {
    file: PathBuf,
    /// Held while the file is written. Locked before `peers`, so that the records written last
    /// are always the newest.
    writing: Mutex<()>,
    peers: Mutex<Vec<Peer>>,
}

impl Peers {
    /// Reads the records. A file that is there but cannot be read is an error, so the pool stays
    /// off instead of replacing it with an empty one.
    pub(super) fn load(file: PathBuf) -> Result<Self, PoolError> {
        let peers = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice(&text).map_err(std::io::Error::from),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error),
        };
        match peers {
            Ok(peers) => Ok(Peers {
                file,
                writing: Mutex::new(()),
                peers: Mutex::new(peers),
            }),
            Err(source) => Err(PoolError::Records { path: file, source }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Peer>> {
        lock(&self.peers)
    }

    /// Writes the records as they are now. It blocks, but not those who only read the records.
    pub(super) fn save_now(&self) -> Result<(), PoolError> {
        let _writing = lock(&self.writing);
        let peers = self.list();
        self.save(&peers)
    }

    /// Writes `peers`; the caller holds `writing`.
    fn save(&self, peers: &[Peer]) -> Result<(), PoolError> {
        let write = || -> std::io::Result<()> {
            if let Some(dir) = self.file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let text = serde_json::to_vec_pretty(peers)?;
            imperium_api::fs::replace_file(&self.file, self.file.with_extension("tmp"), text)
        };
        write().map_err(|source| PoolError::Records {
            path: self.file.clone(),
            source,
        })
    }

    /// The approval key of the computer `id`, which must still be one that sends work here.
    pub(super) fn approval_key(&self, id: &str) -> Option<RelayPublicKey> {
        let held = self.with(id, PoolRight::Serves)?.approval_key?;
        RelayPublicKey::from_bytes(&super::approvals::hex_bytes(&held)?).ok()
    }

    /// Keeps what the computer `id` says it signs with; a paired computer needs no new pairing.
    pub(super) fn set_approval_key(&self, id: &str, key: &str) -> Result<(), PoolError> {
        if super::approvals::hex_bytes::<KEY_LEN>(key).is_none() {
            return Ok(());
        }
        {
            let mut peers = lock(&self.peers);
            let Some(peer) = peers.iter_mut().find(|peer| peer.id == id && peer.serves) else {
                return Ok(());
            };
            if peer.approval_key.as_deref() == Some(key) {
                return Ok(());
            }
            peer.approval_key = Some(key.to_string());
        }
        self.save_now()
    }

    pub(super) fn list(&self) -> Vec<Peer> {
        self.lock().clone()
    }

    pub(super) fn has(&self, id: &str, right: PoolRight) -> bool {
        self.lock()
            .iter()
            .any(|peer| peer.id == id && peer.has(right))
    }

    /// The computer with `key`, when it may send work to this one.
    pub(super) fn serving(&self, key: &NoisePublicKey) -> Option<Peer> {
        let id = id_of(key);
        self.lock()
            .iter()
            .find(|peer| peer.id == id && peer.serves)
            .cloned()
    }

    /// The computer `id`, while it has `right`.
    pub(super) fn with(&self, id: &str, right: PoolRight) -> Option<Peer> {
        self.lock()
            .iter()
            .find(|peer| peer.id == id && peer.has(right))
            .cloned()
    }

    /// Notes that the computer `id`, which this one sends work to, says it listens on `reported`.
    /// These are tried before the ones known already, which stay in case it is wrong. One that is
    /// not on the local network is left out, and so is loopback, which would lead back to this
    /// computer, unless the pairing itself was made over it.
    ///
    /// Whether that changed the record. It is changed in memory only: [`Peers::save_now`] writes
    /// it, which the other computer must not be able to cause as often as it likes.
    pub(super) fn moved(&self, id: &str, reported: &[SocketAddr]) -> bool {
        fn is_loopback(address: &SocketAddr) -> bool {
            address.ip().to_canonical().is_loopback()
        }
        let mut peers = self.lock();
        let Some(peer) = peers.iter_mut().find(|peer| peer.id == id && peer.uses) else {
            return false;
        };
        let loopback = peer.addresses.iter().any(is_loopback);
        let usable = reported.iter().filter(|address| {
            address.port() != 0 && is_lan(address.ip()) && (loopback || !is_loopback(address))
        });
        let mut next: Vec<SocketAddr> = Vec::new();
        for address in usable.chain(&peer.addresses) {
            if next.len() < MAX_ADDRESSES && !next.contains(address) {
                next.push(*address);
            }
        }
        let changed = next != peer.addresses;
        peer.addresses = next;
        changed
    }

    /// Gives the computer with `key` the one `right`, leaving the other as it was; `reach` is
    /// given on the side that connects. Nothing is granted when it cannot be saved.
    pub(super) fn grant(
        &self,
        key: &NoisePublicKey,
        name: &str,
        right: PoolRight,
        reach: Option<Reach>,
    ) -> Result<Peer, PoolError> {
        let id = id_of(key);
        let _writing = lock(&self.writing);
        let mut peers = self.lock();
        let known = peers.iter().find(|peer| peer.id == id);
        let (tls_pin, addresses) = match (reach, known) {
            (Some(reach), _) => (Some(reach.tls_pin), reach.addresses),
            (None, Some(known)) => (known.tls_pin.clone(), known.addresses.clone()),
            (None, None) => (None, Vec::new()),
        };
        let mut peer = Peer {
            key: hex(&key.0),
            name: name.to_string(),
            serves: known.is_some_and(|peer| peer.serves),
            uses: known.is_some_and(|peer| peer.uses),
            tls_pin,
            addresses,
            approval_key: known.and_then(|peer| peer.approval_key.clone()),
            paired_at: chrono::Local::now().to_rfc3339(),
            id,
        };
        peer.set(right, true);
        let mut next: Vec<Peer> = peers
            .iter()
            .filter(|known| known.id != peer.id)
            .cloned()
            .collect();
        next.push(peer.clone());
        self.save(&next)?;
        *peers = next;
        Ok(peer)
    }

    /// Takes `right` (or, with `None`, both) from the computer `id`, and forgets it when it has
    /// none left. Returns it as it was with the rights it lost, `None` when it had none of them.
    /// The rights are gone from memory even when the file cannot be saved, which is the error.
    pub(super) fn clear(
        &self,
        id: &str,
        right: Option<PoolRight>,
    ) -> (Option<Cleared>, Result<(), PoolError>) {
        let _writing = lock(&self.writing);
        let mut peers = self.lock();
        let Some(at) = peers.iter().position(|peer| peer.id == id) else {
            return (None, Ok(()));
        };
        let was = peers[at].clone();
        let lost: Vec<PoolRight> = [PoolRight::Serves, PoolRight::Uses]
            .into_iter()
            .filter(|each| right.is_none_or(|right| right == *each) && was.has(*each))
            .collect();
        if lost.is_empty() {
            return (None, Ok(()));
        }
        for right in &lost {
            peers[at].set(*right, false);
        }
        if !peers[at].serves && !peers[at].uses {
            peers.remove(at);
        }
        let saved = self.save(&peers);
        (Some((was, lost)), saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reach(addresses: &[&str]) -> Reach {
        Reach {
            tls_pin: "sha256/x".into(),
            addresses: addresses.iter().map(|text| text.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn a_computer_paired_earlier_gets_its_approval_key_without_pairing_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("peers.json");
        let peers = Peers::load(file.clone()).unwrap();
        let id = peers
            .grant(&NoisePublicKey([7; 32]), "desk", PoolRight::Serves, None)
            .unwrap()
            .id;
        assert!(peers.approval_key(&id).is_none());
        let key = imperium_remote_proto::keys::RelaySigningKey::generate().public();
        peers.set_approval_key(&id, &hex(&key.to_bytes())).unwrap();
        let reloaded = Peers::load(file).unwrap();
        assert_eq!(
            reloaded.approval_key(&id).unwrap().to_bytes(),
            key.to_bytes()
        );
    }

    #[test]
    fn a_reported_address_is_tried_first_and_only_a_local_one_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("peers.json");
        let peers = Peers::load(file.clone()).unwrap();
        let key = NoisePublicKey([7; 32]);
        let id = peers
            .grant(
                &key,
                "desk",
                PoolRight::Uses,
                Some(reach(&["192.168.1.20:7000"])),
            )
            .unwrap()
            .id;
        let known = || {
            let peer = peers.with(&id, PoolRight::Uses).unwrap();
            assert_eq!(peer.noise_key(), Some(key));
            peer.addresses
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        let far = [
            "8.8.8.8:7000",
            "127.0.0.1:7000",
            "[::ffff:127.0.0.1]:7000",
            "192.168.1.21:0",
        ];
        assert!(!peers.moved(&id, &reach(&far).addresses));
        assert_eq!(known(), ["192.168.1.20:7000"]);
        let moved = reach(&["192.168.1.30:7001"]).addresses;
        assert!(peers.moved(&id, &moved) && !peers.moved(&id, &moved));
        assert_eq!(known(), ["192.168.1.30:7001", "192.168.1.20:7000"]);
        // Written only when asked to, since the other computer decides when this is called.
        let on_disk = || Peers::load(file.clone()).unwrap().list();
        assert_eq!(
            on_disk()[0].addresses,
            reach(&["192.168.1.20:7000"]).addresses
        );
        peers.save_now().unwrap();
        assert_eq!(on_disk(), peers.list());
        // Never more than a code may hold, and the other right leaves them alone.
        let many: Vec<String> = (1..=20).map(|n| format!("10.0.0.{n}:1")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(peers.moved(&id, &reach(&many).addresses));
        peers.grant(&key, "desk", PoolRight::Serves, None).unwrap();
        let kept = on_disk();
        assert_eq!(kept[0].addresses.len(), MAX_ADDRESSES);
        assert_eq!(kept[0].tls_pin.as_deref(), Some("sha256/x"));
    }

    #[test]
    fn a_key_that_does_not_belong_to_the_records_id_is_not_used() {
        let dir = tempfile::tempdir().unwrap();
        let peers = Peers::load(dir.path().join("peers.json")).unwrap();
        let mut peer = peers
            .grant(&NoisePublicKey([7; 32]), "desk", PoolRight::Uses, None)
            .unwrap();
        peer.key = hex(&[8; 32]);
        assert_eq!(peer.noise_key(), None);
        peer.key = "not a key".into();
        assert_eq!(peer.noise_key(), None);
    }

    #[test]
    fn each_right_is_set_and_taken_away_by_itself_and_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pool/peers.json");
        let peers = Peers::load(file.clone()).unwrap();
        let key = NoisePublicKey([7; 32]);
        let id = peers
            .grant(&key, "desk", PoolRight::Serves, None)
            .unwrap()
            .id;
        assert!(peers.has(&id, PoolRight::Serves) && !peers.has(&id, PoolRight::Uses));
        peers
            .grant(&key, "desk", PoolRight::Uses, Some(reach(&[])))
            .unwrap();

        let peers = Peers::load(file.clone()).unwrap();
        assert_eq!(peers.list().len(), 1);
        assert!(peers.has(&id, PoolRight::Serves) && peers.has(&id, PoolRight::Uses));
        let (lost, saved) = peers.clear(&id, Some(PoolRight::Serves));
        saved.unwrap();
        assert_eq!(lost.unwrap().1, [PoolRight::Serves]);
        assert!(!peers.has(&id, PoolRight::Serves) && peers.has(&id, PoolRight::Uses));
        assert!(peers.clear(&id, Some(PoolRight::Serves)).0.is_none());

        let (lost, saved) = peers.clear(&id, None);
        saved.unwrap();
        assert_eq!(lost.unwrap().1, [PoolRight::Uses]);
        assert!(Peers::load(file).unwrap().list().is_empty());
    }

    #[test]
    fn a_damaged_file_is_an_error_and_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("peers.json");
        std::fs::write(&file, "not records").unwrap();
        assert!(matches!(
            Peers::load(file.clone()),
            Err(PoolError::Records { .. })
        ));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "not records");
    }

    #[test]
    fn a_right_that_cannot_be_saved_is_not_granted_but_one_taken_away_stays_away() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pool");
        let peers = Peers::load(folder.join("peers.json")).unwrap();
        let key = NoisePublicKey([7; 32]);
        let id = peers
            .grant(&key, "desk", PoolRight::Serves, None)
            .unwrap()
            .id;
        // The folder is now a file, so nothing can be saved in it.
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, "").unwrap();
        assert!(peers.grant(&key, "desk", PoolRight::Uses, None).is_err());
        assert!(!peers.has(&id, PoolRight::Uses));
        let (lost, saved) = peers.clear(&id, None);
        assert!(lost.is_some() && saved.is_err());
        assert!(!peers.has(&id, PoolRight::Serves));
    }
}
