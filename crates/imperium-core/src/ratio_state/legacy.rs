//! The secret store entries of versions up to 0.2.557: one key per session
//! (`imperium.ratio.key.<session>`) and one head per agent
//! (`imperium.ratio.head.<session>.<agent>`). They filled Windows Credential Manager, so what they
//! hold moves into sealed files and the entries go.
//!
//! An entry is touched only when this data folder shows whose it was. Every daemon of the user
//! shares one secret store, so an entry of a session that is unknown here may belong to an
//! installation with another data folder: it stays.
//!
//! An older version that runs again on the folder cannot open the sealed files and makes new
//! entries. They count only when it saved state here: then a head entry names a chain of the
//! session's batch file ([`Verdict`]). A key alone is made at every resume and holds nothing. A head of
//! a chain that is not here belongs to a copy of the folder.

use std::collections::BTreeSet;
use std::thread::JoinHandle;

use imperium_config::SecretName;
use imperium_engine::ratio::Head;

use super::sealing::{Sealed, key_id};
use super::sessions::Stage;
use super::{KeyError, RatioState, decode_hex, key_name, part, secret};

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

/// What becomes of an older version's head entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// It is the newest state: into the table with it.
    Take,
    /// The table has a newer one.
    Drop,
    /// Not of this folder's session.
    Leave,
}

/// An agent's head as an older version stored it.
struct LegacyHead {
    agent: String,
    name: SecretName,
    head: Head,
}

impl RatioState {
    /// [`RatioState::move_legacy_entries`] on a thread of its own: it asks the secret store about
    /// every session, which may take long. It can end at any point, as when the daemon stops.
    ///
    /// # Errors
    ///
    /// When the thread cannot be started.
    pub fn start_moving_legacy_entries(&self) -> std::io::Result<JoinHandle<()>> {
        let state = self.clone();
        std::thread::Builder::new()
            .name("ratio-entries".into())
            .spawn(move || state.move_legacy_entries())
    }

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
        // The heads get an anchor of this folder's own, if it is a copy: first, before the other
        // folder goes on, and again when the store was too full for it.
        let settled = self.settle_heads();
        let mut removed = self.remove_entries_of_deleted(&recorded.deleted)?;
        let mut failed = None;
        for session in &recorded.kept {
            match self.see_to_session(session) {
                Ok(moved) => removed += moved,
                Err(error) if error.is_store_unavailable() && !error.is_key_missing() => {
                    return Err(error);
                }
                // What is wrong with one session's state does not keep the others from moving.
                Err(error) => failed = Some(error),
            }
        }
        if settled.is_err() {
            self.settle_heads()?;
        }
        failed.map_or(Ok(removed), Err)
    }

    fn settle_heads(&self) -> Result<(), KeyError> {
        match self.ring.first()? {
            Some(root) => self.heads().settle(&root),
            None => Ok(()),
        }
    }

    /// Moves one session's entries, unless it opened before and did so itself.
    fn see_to_session(&self, session: &str) -> Result<usize, KeyError> {
        let mut held = self.sessions.hold(session);
        if held.stage == Stage::Done {
            return Ok(0);
        }
        let removed = self.adopt_legacy_entries(session, held.stage == Stage::Unseen)?;
        held.stage = Stage::Done;
        Ok(removed)
    }

    fn remove_entries_of_deleted(&self, deleted: &BTreeSet<String>) -> Result<usize, KeyError> {
        let file = self.data_dir.join(CLEANED);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let here = self
            .ring
            .first()?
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
            // The list is of a folder in use: a record may have been replaced while it was read.
            let record = self.sessions_dir().join(format!("{session}.meta.json"));
            if !matches!(record.try_exists(), Ok(false)) {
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

    /// Whether the newest batches of a session are not of the chain its saved head names: another
    /// version of Imperium ran since, or a head could not be saved.
    pub(super) fn another_version_ran(&self, session: &str) -> bool {
        self.agents(session).iter().any(|agent| {
            let newest = self.chains(session, agent).pop();
            newest.is_some() && newest != self.heads().chain_hint(session, agent)
        })
    }

    /// The chains of an agent's batches, in the order of the file.
    fn chains(&self, session: &str, agent: &str) -> Vec<String> {
        #[derive(serde::Deserialize)]
        struct Line {
            chain: String,
        }
        let file = self
            .agents_dir(session)
            .join(format!("ratio-store.{agent}.jsonl"));
        let mut chains: Vec<String> = std::fs::read_to_string(file)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Line>(line).ok())
            .map(|line| line.chain)
            .collect();
        chains.dedup();
        chains
    }

    /// The heads an older version stored for the session's agents. A malformed one is left out.
    fn legacy_heads(&self, session: &str) -> Result<Vec<LegacyHead>, KeyError> {
        let mut heads = Vec::new();
        for agent in self.agents(session) {
            let Some(name) = head_name(session, &agent) else {
                continue;
            };
            let stored = self.secrets.load(&name)?;
            if let Some(head) = stored.and_then(|stored| serde_json::from_str(&stored).ok()) {
                heads.push(LegacyHead { agent, name, head });
            }
        }
        Ok(heads)
    }

    /// Moves what an older version stored for a session into the sealed files and removes the
    /// entries; how many. With a sealed key already there, only what is newer and of this folder
    /// counts (see the module), and only when the key `may_change`: not under a session that runs.
    ///
    /// The caller holds the session. Every step can be the last one; the next start goes on.
    ///
    /// # Errors
    ///
    /// Also when the entry is malformed and there is no sealed key.
    pub(super) fn adopt_legacy_entries(
        &self,
        session: &str,
        may_change: bool,
    ) -> Result<usize, KeyError> {
        let key_name = key_name(session).ok();
        let stored = match &key_name {
            Some(name) => self.secrets.load(name)?,
            None => None,
        };
        let heads = self.legacy_heads(session)?;
        if stored.is_none() && heads.is_empty() {
            return Ok(0);
        }
        let root = self.tape_key()?;
        let sealed = match self.sealed_key(session)? {
            Sealed::Open { value, .. } => Some(value),
            Sealed::Missing | Sealed::Damaged => None,
        };
        let key = stored.as_deref().and_then(decode_hex);
        let mut verdicts = Vec::new();
        for legacy in heads {
            let verdict = match self.verdict(session, &legacy, sealed.is_none())? {
                Verdict::Take if !may_change => Verdict::Leave,
                verdict => verdict,
            };
            verdicts.push((legacy, verdict));
        }
        let any = |wanted| verdicts.iter().any(|(_, verdict)| *verdict == wanted);
        let mut removed = 0;
        match (sealed, key) {
            (None, None) if stored.is_some() => {
                return Err(KeyError::other("the session's Ratio key is malformed"));
            }
            // Heads without their key open nothing.
            (None, None) => return Ok(0),
            (None, Some(key)) => self.seal_key(&root, session, &key)?,
            (Some(kept), Some(key)) if kept != key => {
                if any(Verdict::Take) {
                    self.seal_key(&root, session, &key)?;
                } else if any(Verdict::Leave) {
                    return Ok(0);
                }
            }
            (Some(_), _) => {}
        }
        // The key goes first: in a full store it makes room for the anchor of the heads.
        if let Some(name) = key_name.filter(|_| key.is_some()) {
            removed += usize::from(self.secrets.delete(&name)?);
        }
        for (legacy, verdict) in verdicts {
            match verdict {
                Verdict::Leave => continue,
                Verdict::Drop => {}
                Verdict::Take => {
                    self.heads()
                        .set(&root, session, &legacy.agent, &legacy.head)?;
                }
            }
            removed += usize::from(self.secrets.delete(&legacy.name)?);
        }
        Ok(removed)
    }

    /// `first`: the session has no sealed key yet, so nothing of it was moved.
    fn verdict(
        &self,
        session: &str,
        legacy: &LegacyHead,
        first: bool,
    ) -> Result<Verdict, KeyError> {
        let chains = self.chains(session, &legacy.agent);
        if !first && !chains.contains(&legacy.head.chain) {
            return Ok(Verdict::Leave);
        }
        let kept = self.heads().get(session, &legacy.agent)?;
        let newer = kept.is_some_and(|kept| {
            if kept.chain == legacy.head.chain {
                kept.epoch >= legacy.head.epoch
            } else {
                chains.last() == Some(&kept.chain)
            }
        });
        Ok(if newer { Verdict::Drop } else { Verdict::Take })
    }
}
