//! The store heads of every session of this data folder in one sealed file, with one entry in the
//! secret store that says which version of the file is the newest.
//!
//! A head tells whether an agent's journal was rolled back, so it must not be possible to roll the
//! head back with it. The file alone could be replaced by an older copy of itself, which is
//! genuine; so the secret store keeps the file's digest, the **anchor**, and a file it does not
//! name holds no heads. The anchor has a fixed size, however many sessions there are.
//!
//! The anchor's name depends on where the folder is, so a copy of the folder gets an anchor of its
//! own ([`Heads::settle`]) and the two do not refuse each other's versions.
//!
//! A new version names the anchor it replaces and is written before it: after a crash between the
//! two, it is still accepted. The first version under an anchor is written after it: until then
//! the file that was there stays valid.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use imperium_config::SecretName;
use imperium_engine::ratio::Head;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::ring::Ring;
use super::sealing::{self, Sealed};
use super::{KeyError, secret};

/// The file's name in the data folder.
pub(super) const FILE: &str = "ratio-heads.sealed";
/// What the file is sealed as, and the purpose of the key it is sealed under.
const CONTEXT: &str = "ratio store heads";
const PURPOSE: &str = "heads-seal";

/// One read or change at a time: a change reads the file and the anchor and replaces both.
static USING: Mutex<()> = Mutex::new(());

fn using() -> MutexGuard<'static, ()> {
    USING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A session's heads by its agents' [`super::part`].
type Agents = BTreeMap<String, Head>;

#[derive(Debug, Serialize, Deserialize)]
struct Table {
    /// Random, made with the table and kept in its copies.
    seed: String,
    /// Names the anchor: [`Heads::id_here`] of the folder the file was last written in.
    id: String,
    /// The anchor when this version was written; `None` for the first under this `id`.
    prev: Option<String>,
    sessions: BTreeMap<String, Agents>,
}

/// The file as the anchor vouches for it.
enum Found {
    Nothing,
    /// Damaged, or not the newest version: it holds no heads, and is set aside before another
    /// takes its place.
    Refused,
    Table {
        table: Table,
        anchored: String,
    },
}

fn anchor_name(id: &str) -> Result<SecretName, KeyError> {
    secret(format!("imperium.ratio.anchor.{id}")).map_err(KeyError::other)
}

fn digest(text: &str) -> String {
    imperium_api::encoding::hex(&Sha256::digest(text.as_bytes()))
}

/// The heads of one data folder's sessions.
pub(super) struct Heads<'a> {
    folder: PathBuf,
    ring: &'a Ring,
}

impl<'a> Heads<'a> {
    pub(super) fn new(data_dir: &Path, ring: &'a Ring) -> Heads<'a> {
        Heads {
            folder: data_dir.to_owned(),
            ring,
        }
    }

    fn file(&self) -> PathBuf {
        self.folder.join(FILE)
    }

    /// The name of the anchor of a table with `seed` in this folder: always the same one, so a
    /// folder reached by two paths in turn needs two anchors, not one more at each change.
    fn id_here(&self, seed: &str) -> String {
        let folder = self
            .folder
            .canonicalize()
            .unwrap_or_else(|_| self.folder.clone());
        let mut id = digest(&format!("{seed}\0{}", folder.to_string_lossy()));
        id.truncate(16);
        id
    }

    pub(super) fn get(&self, session: &str, agent: &str) -> Result<Option<Head>, KeyError> {
        let _using = using();
        Ok(match self.read()? {
            Found::Table { table, .. } => table
                .sessions
                .get(session)
                .and_then(|agents| agents.get(agent))
                .cloned(),
            Found::Nothing | Found::Refused => None,
        })
    }

    /// Records `head`, sealed under `root`.
    pub(super) fn set(
        &self,
        root: &[u8; 32],
        session: &str,
        agent: &str,
        head: &Head,
    ) -> Result<(), KeyError> {
        let _using = using();
        let found = self.read()?;
        self.write(root, found, |sessions| {
            sessions
                .entry(session.to_owned())
                .or_default()
                .insert(agent.to_owned(), head.clone());
        })
    }

    /// Removes a session's heads.
    pub(super) fn forget(&self, root: &[u8; 32], session: &str) -> Result<(), KeyError> {
        let _using = using();
        match self.read()? {
            Found::Table { table, anchored } if table.sessions.contains_key(session) => {
                self.write(root, Found::Table { table, anchored }, |sessions| {
                    sessions.remove(session);
                })
            }
            _ => Ok(()),
        }
    }

    /// Gives the table an anchor of its own when it was written in another folder: this one is a
    /// copy of that, or was moved. Done at the daemon's start, before the other folder's next
    /// change makes this version look old.
    pub(super) fn settle(&self, root: &[u8; 32]) -> Result<(), KeyError> {
        let _using = using();
        match self.read()? {
            Found::Table { table, anchored } if table.id != self.id_here(&table.seed) => {
                self.write(root, Found::Table { table, anchored }, |_| {})
            }
            _ => Ok(()),
        }
    }

    fn open(&self) -> Result<Sealed<Table>, KeyError> {
        sealing::read(self.ring, &self.file(), PURPOSE, CONTEXT, |plain| {
            serde_json::from_slice(plain).ok()
        })
    }

    /// The chain the file names for an agent, without asking the secret store whether the file is
    /// the newest: a hint only.
    pub(super) fn chain_hint(&self, session: &str, agent: &str) -> Option<String> {
        match self.open().ok()? {
            Sealed::Open { value, .. } => {
                let head = value.sessions.get(session)?.get(agent)?;
                Some(head.chain.clone())
            }
            Sealed::Missing | Sealed::Damaged => None,
        }
    }

    /// # Errors
    ///
    /// Also when the secret store holds no anchor for a table that opens: like a missing key, that
    /// is another store than the one the table was written with, and no reason to replace it.
    fn read(&self) -> Result<Found, KeyError> {
        let file = self.file();
        let (table, text) = match self.open()? {
            Sealed::Missing => return Ok(Found::Nothing),
            Sealed::Damaged => {
                tracing::warn!(file = %file.display(), "the Ratio store heads are damaged");
                return Ok(Found::Refused);
            }
            Sealed::Open { value, text } => (value, text),
        };
        let anchored = self
            .ring
            .store()
            .load(&anchor_name(&table.id)?)?
            .ok_or_else(KeyError::key_missing)?;
        if anchored == digest(&text) || table.prev.as_ref() == Some(&anchored) {
            return Ok(Found::Table { table, anchored });
        }
        tracing::warn!(file = %file.display(), "the Ratio store heads are not the newest ones");
        Ok(Found::Refused)
    }

    /// Writes the next version of what was `found`, with `change` made to it.
    fn write(
        &self,
        root: &[u8; 32],
        found: Found,
        change: impl FnOnce(&mut BTreeMap<String, Agents>),
    ) -> Result<(), KeyError> {
        let refused = matches!(found, Found::Refused);
        let (mut table, anchored) = match found {
            Found::Table { table, anchored } => (table, Some(anchored)),
            Found::Nothing | Found::Refused => {
                let seed = imperium_engine::new_session_id()
                    .map_err(|error| KeyError::other(format!("no table seed: {error}")))?;
                let table = Table {
                    seed,
                    id: String::new(),
                    prev: None,
                    sessions: BTreeMap::new(),
                };
                (table, None)
            }
        };
        change(&mut table.sessions);
        let here = self.id_here(&table.seed);
        let stays = table.id == here;
        table.id = here;
        table.prev = anchored.filter(|_| stays);
        let anchor = anchor_name(&table.id)?;
        let plain = serde_json::to_vec(&table).map_err(|e| KeyError::other(e.to_string()))?;
        let text = sealing::seal(root, PURPOSE, CONTEXT, &plain)?;
        let file = self.file();
        if stays {
            // When the anchor cannot be replaced the file stays: it follows the anchor, which a
            // call that timed out may still replace.
            imperium_config::write_sealed_file(&file, &text)?;
            self.ring.store().store(&anchor, &digest(&text))?;
        } else {
            self.ring.store().store(&anchor, &digest(&text))?;
            if refused {
                sealing::set_aside(&file)?;
            }
            imperium_config::write_sealed_file(&file, &text)?;
        }
        Ok(())
    }
}
