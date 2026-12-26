//! The store heads of every session of this data folder in one sealed file, with one entry in the
//! secret store that says which version of the file is the newest.
//!
//! A head tells whether an agent's journal was rolled back, so it must not be possible to roll the
//! head back with it. The file alone could be replaced by an older copy of itself, which is
//! genuine; so the secret store keeps the file's digest, the **anchor**, and a file it does not
//! name holds no heads. The anchor has a fixed size, however many sessions there are.
//!
//! The file is written before the anchor, and names the anchor it replaces: after a crash between
//! the two, the newer file is still accepted.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

use imperium_config::{SecretName, SecretStore};
use imperium_engine::ratio::{Head, purpose_key};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{KeyError, secret};

/// The file's name in the data folder.
const FILE: &str = "ratio-heads.sealed";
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
    /// Names the file's anchor in the secret store, which several data folders may share.
    id: String,
    /// The anchor when this version was written; `None` for the first.
    prev: Option<String>,
    sessions: BTreeMap<String, Agents>,
}

/// The table as it stands, with the anchor the secret store holds for it.
struct Current {
    table: Table,
    anchored: Option<String>,
}

fn anchor_name(id: &str) -> Result<SecretName, KeyError> {
    secret(format!("imperium.ratio.anchor.{id}")).map_err(KeyError::other)
}

fn digest(text: &str) -> String {
    imperium_api::encoding::hex(&Sha256::digest(text.as_bytes()))
}

/// The heads of one data folder's sessions, under the user's key `root`.
pub(super) struct Heads<'a> {
    file: PathBuf,
    secrets: &'a dyn SecretStore,
    root: &'a [u8; 32],
}

impl<'a> Heads<'a> {
    pub(super) fn new(
        data_dir: &std::path::Path,
        secrets: &'a dyn SecretStore,
        root: &'a [u8; 32],
    ) -> Heads<'a> {
        Heads {
            file: data_dir.join(FILE),
            secrets,
            root,
        }
    }

    pub(super) fn get(&self, session: &str, agent: &str) -> Result<Option<Head>, KeyError> {
        let _using = using();
        Ok(self
            .read()?
            .and_then(|current| current.table.sessions.get(session)?.get(agent).cloned()))
    }

    /// Records `head`. Whether it is the first of this agent.
    pub(super) fn set(&self, session: &str, agent: &str, head: &Head) -> Result<bool, KeyError> {
        let _using = using();
        let mut current = match self.read()? {
            Some(current) => current,
            None => Current {
                table: Table {
                    id: imperium_engine::new_session_id()
                        .map_err(|error| KeyError::other(format!("no anchor id: {error}")))?,
                    prev: None,
                    sessions: BTreeMap::new(),
                },
                anchored: None,
            },
        };
        let replaced = current
            .table
            .sessions
            .entry(session.to_owned())
            .or_default()
            .insert(agent.to_owned(), head.clone());
        self.write(current)?;
        Ok(replaced.is_none())
    }

    /// Removes a session's heads.
    pub(super) fn forget(&self, session: &str) -> Result<(), KeyError> {
        let _using = using();
        match self.read()? {
            Some(mut current) if current.table.sessions.remove(session).is_some() => {
                self.write(current)
            }
            _ => Ok(()),
        }
    }

    /// The file as the anchor vouches for it; `None` when there is none or it was not sealed by
    /// this user's key. One the anchor does not name holds no heads.
    fn read(&self) -> Result<Option<Current>, KeyError> {
        let bytes = match std::fs::read(&self.file) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(KeyError::other(format!("{}: {error}", self.file.display())));
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let opened = imperium_config::open_sealed(&purpose_key(self.root, PURPOSE), CONTEXT, &text)
            .and_then(|plain| serde_json::from_slice::<Table>(&plain).ok());
        let Some(mut table) = opened else {
            tracing::warn!(file = %self.file.display(), "the Ratio store heads do not open under the user's key; starting anew");
            return Ok(None);
        };
        let anchored = self.secrets.load(&anchor_name(&table.id)?)?;
        let newest = anchored == table.prev || anchored.as_ref() == Some(&digest(&text));
        if !newest {
            tracing::warn!(file = %self.file.display(), "the Ratio store heads are not the newest ones; starting anew");
            table.sessions.clear();
        }
        Ok(Some(Current { table, anchored }))
    }

    /// Writes the next version of the file, then its anchor.
    fn write(&self, current: Current) -> Result<(), KeyError> {
        let Current {
            mut table,
            anchored,
        } = current;
        table.prev = anchored;
        let plain = serde_json::to_vec(&table).map_err(|e| KeyError::other(e.to_string()))?;
        let text = imperium_config::seal(&purpose_key(self.root, PURPOSE), CONTEXT, &plain)?;
        imperium_config::write_sealed_file(&self.file, &text)?;
        let stored = self.secrets.store(&anchor_name(&table.id)?, &digest(&text));
        if let Err(error) = stored {
            // Without any anchor every such file would pass as the first version. (After a later
            // failure the file stays: it follows the anchor, which may still have been replaced
            // by a call that timed out.)
            if table.prev.is_none() {
                let _ = std::fs::remove_file(&self.file);
            }
            return Err(error.into());
        }
        Ok(())
    }
}
