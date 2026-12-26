//! The secret store entries of versions up to 0.2.557: one key per session
//! (`imperium.ratio.key.<session>`) and one head per agent
//! (`imperium.ratio.head.<session>.<agent>`). They filled Windows Credential Manager, so what they
//! hold moves into sealed files and the entries go.
//!
//! An entry is touched only when this data folder shows whose it was. Every daemon of the user
//! shares one secret store, so an entry of a session that is unknown here may belong to an
//! installation with another data folder: it stays. An older version that runs again in between
//! makes new entries, which are newer than the files: they win, and go the same way.

use std::collections::BTreeSet;

use imperium_config::SecretName;
use imperium_engine::ratio::Head;

use super::sealing::{Sealed, key_id};
use super::{KeyError, RatioState, decode_hex, key_name, part, secret, stored_tape_key};

/// The file of the data folder that lists the deleted sessions whose entries are gone, one id on a
/// line, so each is looked for once. Its first line names the user's key, and so the secret store
/// that was looked in: the list says nothing of another one.
const CLEANED: &str = "ratio-entries-removed";

fn head_name(session: &str, agent: &str) -> Option<SecretName> {
    secret(format!("imperium.ratio.head.{}.{agent}", part(session))).ok()
}

/// The sessions this data folder knows.
struct Recorded {
    /// Those with a record: running, resumable or archived.
    kept: BTreeSet<String>,
    /// Those with a journal and no record any more: deleted, and nothing can resume them.
    deleted: BTreeSet<String>,
}

impl RatioState {
    /// Moves what older versions stored for this folder's sessions into sealed files, and removes
    /// the entries of its deleted sessions, those first: they make room in a full store. Called at
    /// every start; a failure leaves the rest for the next one.
    pub fn move_legacy_entries(&self) {
        if self.secrets.read_only() {
            return;
        }
        match self.move_entries() {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(removed, "removed older Ratio entries from the secret store")
            }
            Err(error) => tracing::warn!(
                %error,
                "could not see to every older Ratio entry in the secret store; the next start tries again"
            ),
        }
    }

    /// How many entries were removed.
    fn move_entries(&self) -> Result<usize, KeyError> {
        let recorded = self
            .recorded_sessions()
            .map_err(|error| KeyError::other(format!("could not list the sessions: {error}")))?;
        let mut removed = self.remove_entries_of_deleted(&recorded.deleted)?;
        // A session whose own key is missing does not keep the others from moving.
        let mut failed = None;
        for session in &recorded.kept {
            match self.adopt_legacy_entries(session) {
                Ok(moved) => removed += moved,
                Err(error) if error.is_key_missing() => failed = Some(error),
                Err(error) => return Err(error),
            }
        }
        // The heads get an anchor of this folder's own, if it is a copy.
        if let Some(root) = stored_tape_key(self.secrets.as_ref())? {
            self.heads().settle(&root)?;
        }
        failed.map_or(Ok(removed), Err)
    }

    fn remove_entries_of_deleted(&self, deleted: &BTreeSet<String>) -> Result<usize, KeyError> {
        let file = self.data_dir.join(CLEANED);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let here = stored_tape_key(self.secrets.as_ref())?
            .map_or_else(|| "none".to_owned(), |key| key_id(&key));
        let cleaned: BTreeSet<&str> = match text.split_once('\n') {
            Some((store, ids)) if store == here => ids.lines().collect(),
            _ => BTreeSet::new(),
        };
        let mut removed = 0;
        let mut added = false;
        for session in deleted {
            if cleaned.contains(session.as_str()) {
                continue;
            }
            for name in self.legacy_names(session) {
                removed += usize::from(self.secrets.delete(&name)?);
            }
            added = true;
        }
        if added {
            let mut list = here;
            for session in deleted {
                list.push('\n');
                list.push_str(session);
            }
            if let Err(error) = std::fs::write(&file, list) {
                tracing::warn!(%error, "could not record the sessions whose Ratio entries were removed");
            }
        }
        Ok(removed)
    }

    /// Moves what an older version stored for one session; how many entries that removed.
    fn adopt_legacy_entries(&self, session: &str) -> Result<usize, KeyError> {
        let mut moved = usize::from(self.adopt_legacy_key(session)?.is_some());
        for agent in self.agents(session) {
            moved += usize::from(self.adopt_legacy_head(session, &agent)?.is_some());
        }
        Ok(moved)
    }

    /// Fails when any entry of the folder cannot be read: a session whose record was not seen
    /// would pass as deleted.
    fn recorded_sessions(&self) -> std::io::Result<Recorded> {
        let mut kept = BTreeSet::new();
        let mut journals = BTreeSet::new();
        let entries = match std::fs::read_dir(self.sessions_dir()) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        for entry in entries.into_iter().flatten() {
            let name = entry?.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(id) = name.strip_suffix(".meta.json") {
                kept.insert(id.to_owned());
            } else if let Some(id) = name.strip_suffix(".jsonl")
                // `<id>.turns.jsonl` is not a session's journal.
                && !id.contains('.')
            {
                journals.insert(id.to_owned());
            }
        }
        let deleted = journals.difference(&kept).cloned().collect();
        Ok(Recorded { kept, deleted })
    }

    /// The agents of a session that may have a head, by their [`part`]: the root, and those with
    /// store batches in a file.
    fn agents(&self, session: &str) -> BTreeSet<String> {
        std::fs::read_dir(self.agents_dir(session))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name();
                let agent = name
                    .to_str()?
                    .strip_prefix("ratio-store.")?
                    .strip_suffix(".jsonl")?;
                Some(agent.to_owned())
            })
            .chain(["root".to_owned()])
            .collect()
    }

    /// The names an older version gave a session's entries.
    pub(super) fn legacy_names(&self, session: &str) -> Vec<SecretName> {
        self.agents(session)
            .iter()
            .filter_map(|agent| head_name(session, agent))
            .chain(key_name(session).ok())
            .collect()
    }

    /// Moves a session's key into its sealed file, then removes the entry, and gives the key. Only
    /// an older version makes the entry, so a sealed key that differs is older, and is set aside.
    /// A malformed one stays, for the session's start to report.
    pub(super) fn adopt_legacy_key(&self, session: &str) -> Result<Option<[u8; 32]>, KeyError> {
        let Ok(name) = key_name(session) else {
            return Ok(None);
        };
        let Some(key) = self
            .secrets
            .load(&name)?
            .and_then(|stored| decode_hex(&stored))
        else {
            return Ok(None);
        };
        let root = self.tape_key()?;
        let sealed = self.sealed_key(session)?;
        if !matches!(sealed, Sealed::Open { value, .. } if value == key) {
            self.seal_key(&root, session, &key)?;
        }
        self.secrets.delete(&name)?;
        Ok(Some(key))
    }

    /// An agent's head as an older version stored it, and its entry.
    pub(super) fn legacy_head(
        &self,
        session: &str,
        agent: &str,
    ) -> Result<Option<(SecretName, Head)>, KeyError> {
        let Some(name) = head_name(session, agent) else {
            return Ok(None);
        };
        let stored = self.secrets.load(&name)?;
        Ok(stored
            .and_then(|stored| serde_json::from_str(&stored).ok())
            .map(|head| (name, head)))
    }

    /// Moves an agent's head into the sealed table, then removes the entry, and gives the head that
    /// counts: the one of the entry, unless the table is further on the same chain. (An older
    /// version that ran since could not read the table, and began another chain.)
    pub(super) fn adopt_legacy_head(
        &self,
        session: &str,
        agent: &str,
    ) -> Result<Option<Head>, KeyError> {
        let Some((name, head)) = self.legacy_head(session, agent)? else {
            return Ok(None);
        };
        let root = self.tape_key()?;
        let newer = self
            .heads()
            .get(session, agent)?
            .filter(|kept| kept.chain == head.chain && kept.epoch >= head.epoch);
        let head = match newer {
            Some(kept) => kept,
            None => {
                self.heads().set(&root, session, agent, &head)?;
                head
            }
        };
        self.secrets.delete(&name)?;
        Ok(Some(head))
    }

    /// Removes an agent's head entry, which the sealed table replaced.
    pub(super) fn drop_legacy_head(&self, session: &str, agent: &str) {
        if let Some(name) = head_name(session, agent)
            && let Err(error) = self.secrets.delete(&name)
        {
            tracing::warn!(%error, session, "could not remove an older Ratio head from the secret store");
        }
    }
}
