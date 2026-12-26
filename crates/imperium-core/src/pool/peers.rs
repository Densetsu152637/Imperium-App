//! `<data>/pool/peers.json`: the paired computers. Each is known by its Noise public key, pinned
//! at pairing, and holds two rights that are set and taken away separately.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use imperium_api::encoding::hex;
use imperium_protocol::methods::PoolRight;
use imperium_remote_proto::keys::NoisePublicKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::PoolError;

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
    tls_pin: Option<String>,
    pub(super) paired_at: String,
}

impl Peer {
    pub(super) fn has(&self, right: PoolRight) -> bool {
        match right {
            PoolRight::Serves => self.serves,
            PoolRight::Uses => self.uses,
        }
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
                peers: Mutex::new(peers),
            }),
            Err(source) => Err(PoolError::Records { path: file, source }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Peer>> {
        self.peers.lock().unwrap_or_else(PoisonError::into_inner)
    }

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

    /// Gives the computer with `key` the one `right`, leaving the other as it was. Nothing is
    /// granted when it cannot be saved.
    pub(super) fn grant(
        &self,
        key: &NoisePublicKey,
        name: &str,
        right: PoolRight,
        tls_pin: Option<String>,
    ) -> Result<Peer, PoolError> {
        let id = id_of(key);
        let mut peers = self.lock();
        let known = peers.iter().find(|peer| peer.id == id);
        let mut peer = Peer {
            key: hex(&key.0),
            name: name.to_string(),
            serves: known.is_some_and(|peer| peer.serves),
            uses: known.is_some_and(|peer| peer.uses),
            tls_pin: tls_pin.or_else(|| known.and_then(|peer| peer.tls_pin.clone())),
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
            .grant(&key, "desk", PoolRight::Uses, Some("sha256/x".into()))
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
