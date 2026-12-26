//! The secret store entries of versions up to 0.2.557: one key per session
//! (`imperium.ratio.key.<session>`) and one head per agent
//! (`imperium.ratio.head.<session>.<agent>`). They filled Windows Credential Manager, so what they
//! hold moves into sealed files and the entries go.
//!
//! An entry is touched only when this data folder shows whose it was. Every daemon of the user
//! shares one secret store, so an entry of a session that is unknown here may belong to an
//! installation with another data folder: it stays.

use std::collections::BTreeSet;

use imperium_config::SecretName;
use imperium_engine::ratio::Head;

use super::{KeyError, RatioState, decode_hex, key_name, part, secret, user_tape_key};

/// Written to the data folder once every entry of its sessions was seen to.
const DONE: &str = "ratio-entries-moved";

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
    /// the entries of its deleted sessions, those first: they make room in a full store. Done
    /// once; a failure leaves the rest for the next start.
    pub fn move_legacy_entries(&self) {
        let done = self.data_dir.join(DONE);
        if self.secrets.read_only() || done.exists() {
            return;
        }
        let recorded = match self.recorded_sessions() {
            Ok(recorded) => recorded,
            Err(error) => {
                tracing::warn!(%error, "could not list the sessions whose Ratio entries are to be moved");
                return;
            }
        };
        if recorded.kept.is_empty() && recorded.deleted.is_empty() {
            return;
        }
        match self.move_entries_of(&recorded) {
            Ok(removed) => {
                if removed > 0 {
                    tracing::info!(removed, "removed older Ratio entries from the secret store");
                }
                if let Err(error) = std::fs::write(&done, "") {
                    tracing::warn!(%error, "could not record that the older Ratio entries were moved");
                }
            }
            Err(error) => tracing::warn!(
                %error,
                "could not move every older Ratio entry out of the secret store; the next start tries again"
            ),
        }
    }

    /// How many entries were removed.
    fn move_entries_of(&self, recorded: &Recorded) -> Result<usize, KeyError> {
        let mut removed = 0;
        for session in &recorded.deleted {
            for name in self.legacy_names(session) {
                removed += usize::from(self.secrets.delete(&name)?);
            }
        }
        for session in &recorded.kept {
            removed += usize::from(self.adopt_legacy_key(session)?);
        }
        for session in &recorded.kept {
            for agent in self.agents(session) {
                removed += usize::from(self.adopt_legacy_head(session, &agent)?.is_some());
            }
        }
        Ok(removed)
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

    /// Moves a session's key into its sealed file, then removes the entry. Whether there was one.
    /// A malformed one stays, for the session's start to report.
    pub(super) fn adopt_legacy_key(&self, session: &str) -> Result<bool, KeyError> {
        let Ok(name) = key_name(session) else {
            return Ok(false);
        };
        let Some(key) = self
            .secrets
            .load(&name)?
            .and_then(|stored| decode_hex(&stored))
        else {
            return Ok(false);
        };
        let root = user_tape_key(self.secrets.as_ref())?;
        if self.sealed_key(&root, session)?.is_none() {
            self.seal_key(&root, session, &key)?;
        }
        self.secrets.delete(&name)?;
        Ok(true)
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

    /// Moves an agent's head into the sealed table, then removes the entry. A newer one there
    /// wins.
    pub(super) fn adopt_legacy_head(
        &self,
        session: &str,
        agent: &str,
    ) -> Result<Option<Head>, KeyError> {
        let Some((name, head)) = self.legacy_head(session, agent)? else {
            return Ok(None);
        };
        let root = user_tape_key(self.secrets.as_ref())?;
        let heads = self.heads(&root);
        let head = match heads.get(session, agent)? {
            Some(newer) => newer,
            None => {
                heads.set(session, agent, &head)?;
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
