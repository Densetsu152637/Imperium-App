//! The computers this phone is paired with: where each one is and which key it must hold. The file
//! has no secret in it; the device token is in the platform's credential store.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE: &str = "computers.json";

/// One paired computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Computer {
    /// Made by the phone, never by the computer: it names the token in the credential store.
    pub id: String,
    /// What the user sees: the computer's host.
    pub name: String,
    /// The `wss://` address.
    pub url: String,
    /// The SHA-256 of the computer's key, 64 hexadecimal characters.
    pub pin: String,
    /// The computer's Noise public key, as hex, when the phone paired by keys: the credential
    /// store then holds this phone's private key, not a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_key: Option<String>,
    /// The computer's address at the relay, as hex, when it can also be reached through it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_addr: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Contents {
    /// The number the next new computer's id gets. Never reused, so a token that could not be
    /// deleted is never read for another computer.
    next: u64,
    computers: Vec<Computer>,
}

/// The list and the file it is kept in.
pub struct ComputerStore {
    path: PathBuf,
    contents: Contents,
}

impl ComputerStore {
    /// Reads the list from `dir`, which is made when it is missing. A file that does not parse is
    /// set aside and the list starts empty: the phone then has to be paired again.
    pub fn open(dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("the app's data folder could not be made: {error}"))?;
        let path = dir.join(FILE);
        let contents = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(contents) => contents,
                Err(_) => {
                    std::fs::rename(&path, path.with_extension("broken")).map_err(|error| {
                        format!("the damaged list of computers could not be set aside: {error}")
                    })?;
                    Contents::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Contents::default(),
            Err(error) => return Err(format!("the list of computers could not be read: {error}")),
        };
        Ok(ComputerStore { path, contents })
    }

    pub fn all(&self) -> &[Computer] {
        &self.contents.computers
    }

    pub fn get(&self, id: &str) -> Option<&Computer> {
        self.contents
            .computers
            .iter()
            .find(|computer| computer.id == id)
    }

    /// The record a pairing with the key `pin` at `url` belongs to: the computer with that key
    /// (its address may have changed), else the one at that address (its key may have), else a
    /// new one. Nothing is saved.
    pub fn record_for(&self, name: &str, url: &str, pin: &str) -> Computer {
        let known = self
            .all()
            .iter()
            .find(|computer| computer.pin == pin)
            .or_else(|| self.all().iter().find(|computer| computer.url == url));
        Computer {
            id: known.map_or_else(
                || format!("computer-{}", self.contents.next),
                |computer| computer.id.clone(),
            ),
            name: name.into(),
            url: url.into(),
            pin: pin.into(),
            daemon_key: None,
            relay_addr: None,
        }
    }

    /// The record of a pairing through the relay alone. Such a computer has no address and no
    /// TLS key, so it is known by its Noise key `daemon_key`, else it is a new one. Nothing is
    /// saved.
    pub fn record_for_relay(&self, name: &str, daemon_key: &str) -> Computer {
        let known = self
            .all()
            .iter()
            .find(|computer| computer.daemon_key.as_deref() == Some(daemon_key));
        Computer {
            id: known.map_or_else(
                || format!("computer-{}", self.contents.next),
                |computer| computer.id.clone(),
            ),
            name: name.into(),
            url: String::new(),
            pin: String::new(),
            daemon_key: Some(daemon_key.into()),
            relay_addr: None,
        }
    }

    /// Adds `computer`, or replaces the one with its id. On an error the list is unchanged.
    pub fn save(&mut self, computer: Computer) -> Result<(), String> {
        let mut next = self.contents.clone();
        match next.computers.iter_mut().find(|old| old.id == computer.id) {
            Some(old) => *old = computer,
            None => {
                next.next += 1;
                next.computers.push(computer);
            }
        }
        self.replace(next)
    }

    /// Forgets the computer. On an error the list is unchanged.
    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        let mut next = self.contents.clone();
        next.computers.retain(|computer| computer.id != id);
        self.replace(next)
    }

    /// Writes the list beside the file and moves it into place, so a crash leaves a whole file.
    fn replace(&mut self, contents: Contents) -> Result<(), String> {
        let fail = |error: std::io::Error| format!("the list of computers was not saved: {error}");
        let bytes = serde_json::to_vec(&contents)
            .map_err(|error| format!("the list of computers was not saved: {error}"))?;
        let partial = self.path.with_extension("partial");
        let mut file = std::fs::File::create(&partial).map_err(fail)?;
        file.write_all(&bytes).map_err(fail)?;
        file.sync_all().map_err(fail)?;
        drop(file);
        std::fs::rename(&partial, &self.path).map_err(fail)?;
        self.contents = contents;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computers_without_an_address_are_told_apart_by_their_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ComputerStore::open(dir.path()).unwrap();
        let first = store.record_for_relay("a", "k1");
        store.save(first.clone()).unwrap();
        let second = store.record_for_relay("b", "k2");
        assert_ne!(
            second.id, first.id,
            "two computers must not overwrite each other"
        );
        store.save(second).unwrap();
        assert_eq!(store.record_for_relay("a", "k1").id, first.id);
        assert_eq!(store.all().len(), 2);
    }

    #[test]
    fn a_new_key_or_a_new_address_keeps_the_computer_and_ids_are_never_reused() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ComputerStore::open(dir.path()).unwrap();
        let first = store.record_for("a", "wss://a/rpc", "p1");
        store.save(first.clone()).unwrap();
        assert_eq!(store.record_for("b", "wss://b/rpc", "p1").id, first.id);
        assert_eq!(store.record_for("a", "wss://a/rpc", "p2").id, first.id);
        assert_ne!(store.record_for("b", "wss://b/rpc", "p2").id, first.id);

        store.remove(&first.id).unwrap();
        let mut store = ComputerStore::open(dir.path()).unwrap();
        assert!(store.all().is_empty());
        let second = store.record_for("a", "wss://a/rpc", "p1");
        assert_ne!(second.id, first.id);
        store.save(second.clone()).unwrap();
        assert_eq!(ComputerStore::open(dir.path()).unwrap().all(), [second]);
    }

    #[test]
    fn a_damaged_file_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE), "{").unwrap();
        assert!(ComputerStore::open(dir.path()).unwrap().all().is_empty());
        assert!(dir.path().join("computers.broken").exists());
    }
}
