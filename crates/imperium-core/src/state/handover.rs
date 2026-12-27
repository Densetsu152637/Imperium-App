//! The daemon's side of the ownership records ([`crate::handover`]): the refusals a session that
//! runs elsewhere gets, the restore check at start-up and the branches that settle it.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use imperium_config::SecretName;

use super::DaemonState;
use super::branch::BranchRequest;
use super::protect::HANDOVER_DIR;
use crate::handover::{
    Ended, Epoch, Far, Home, Loaded, Marker, Record, State, load, restored, save,
};

/// The calls another computer makes about a session it hands to this one.
#[cfg(feature = "handover")]
mod far;
/// The project files that travel with a hand-over.
#[cfg(feature = "handover")]
mod files;
/// What this daemon does to hand one of its own sessions over and back.
#[cfg(feature = "handover")]
mod home;

const MARKER: &str = "marker.json";
/// The sessions frozen by a detected restore, until the user decided about each.
const RESTORED: &str = "restored.json";
const AUDIT: &str = "audit.jsonl";
/// The branch already made of each session a restore froze, so that asking again makes no more.
const BRANCHED: &str = "branched.json";

fn plain(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Held while the records and the two copies of the marker change or are compared.
fn marker_lock() -> std::sync::MutexGuard<'static, ()> {
    static MARKERS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    MARKERS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn marker_from(text: &str) -> Option<Marker> {
    serde_json::from_str(text).ok()
}

impl DaemonState {
    fn handover_dir(&self) -> PathBuf {
        self.paths.data_dir().join(HANDOVER_DIR)
    }

    fn record_path(&self, id: &str) -> PathBuf {
        self.handover_dir().join(format!("{id}.json"))
    }

    fn restored_ids(&self) -> Vec<String> {
        match std::fs::read(self.handover_dir().join(RESTORED)) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// Why the conversation of `id` cannot be rewound to the point `journal_bytes` into its
    /// journal, if a hand-over is the reason.
    pub(crate) fn handover_rewind_refusal(
        &self,
        id: &str,
        journal_bytes: u64,
    ) -> Option<&'static str> {
        if !plain(id) {
            return None;
        }
        let Loaded::Record(record) = load(&self.record_path(id)) else {
            return None;
        };
        let far = matches!(record.state, State::Far(_));
        let path = self
            .paths
            .data_dir()
            .join("sessions")
            .join(format!("{id}.jsonl"));
        let Ok((journal, _)) = imperium_engine::journal_bytes(&path) else {
            return Some("the journal cannot be read, so the point cannot be checked");
        };
        rewind_refusal(far, record.events, &journal, journal_bytes)
    }

    /// Why nothing may be added to session `id` here, if so.
    pub(crate) fn handover_refusal(&self, id: &str) -> Option<String> {
        if !plain(id) {
            return None;
        }
        let loaded = load(&self.record_path(id));
        if let Some(why) = loaded.refusal() {
            return Some(why);
        }
        match loaded {
            Loaded::Record(record) if self.restored_ids().iter().any(|held| held == id) => {
                Some(format!(
                    "this installation was restored from a backup, and `{}` may run this session: \
                     wait, or continue it as a branch here",
                    record.peer
                ))
            }
            _ => None,
        }
    }

    /// Every readable record, by session id.
    fn handover_records(&self) -> Vec<(String, Record)> {
        let Ok(entries) = std::fs::read_dir(self.handover_dir()) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let id = name.strip_suffix(".json")?;
                match load(&entry.path()) {
                    Loaded::Record(record) if plain(id) => Some((id.to_string(), record)),
                    _ => None,
                }
            })
            .collect()
    }

    fn marker_secret(&self) -> Option<SecretName> {
        SecretName::internal_owned(Marker::secret_name(self.paths.data_dir()))
    }

    fn marker_file(&self) -> Option<PathBuf> {
        self.settings().handover.marker_file.clone()
    }

    /// The copies of the marker outside the data folder: the secret store unless it is itself
    /// inside that folder, and `handover.marker_file`. `None` when one of them cannot be read,
    /// which says nothing about a restore.
    fn outside_markers(&self) -> Option<Vec<Option<Marker>>> {
        let mut copies = Vec::new();
        let secret = self.marker_secret();
        let file = self.marker_file();
        // With no other place at all the store is still read, wherever it is.
        let counted = !self.secrets.kept_inside(self.paths.data_dir()) || file.is_none();
        if counted && let Some(name) = secret {
            let text = self.secrets.load(&name).ok()?;
            copies.push(text.as_deref().and_then(marker_from));
        }
        if let Some(file) = file {
            match std::fs::read_to_string(file) {
                Ok(text) => copies.push(marker_from(&text)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => copies.push(None),
                Err(_) => return None,
            }
        }
        Some(copies)
    }

    /// Whether there is a place for the second copy that a restore of the data folder does not
    /// bring back with it.
    #[cfg(feature = "handover")]
    pub(crate) fn has_outside_marker_place(&self) -> bool {
        self.marker_file().is_some() || !self.secrets.kept_inside(self.paths.data_dir())
    }

    fn inside_marker(&self) -> Option<Marker> {
        std::fs::read_to_string(self.handover_dir().join(MARKER))
            .ok()
            .and_then(|text| marker_from(&text))
    }

    fn marker_records(&self) -> Vec<(String, Epoch, String)> {
        self.handover_records()
            .into_iter()
            .map(|(id, record)| (id, record.epoch, record.peer))
            .collect()
    }

    /// Writes the outside copy first (a refusal there stops the hand-over before anything
    /// changed), then the one in the data folder.
    fn write_markers(&self) -> Result<(), String> {
        let marker = Marker::after(self.inside_marker().as_ref(), &self.marker_records());
        let text = serde_json::to_string(&marker).map_err(|error| error.to_string())?;
        let stored = self
            .marker_secret()
            .is_some_and(|name| self.secrets.store(&name, &text).is_ok());
        match self.marker_file() {
            Some(file) => {
                write_flushed(&file, text.as_bytes()).map_err(|error| error.to_string())?;
            }
            None if stored => {}
            None => {
                return Err(
                    "there is nowhere to keep the second copy of the hand-over marker: the \
                     secret store is unavailable and `handover.marker_file` is not set"
                        .to_string(),
                );
            }
        }
        write_flushed(&self.handover_dir().join(MARKER), text.as_bytes())
            .map_err(|error| error.to_string())
    }

    /// Appends who did what to which session; it holds no conversation text.
    fn handover_audit(&self, event: &str, id: &str, peer: &str) {
        let line = serde_json::json!({
            "at": chrono::Local::now().to_rfc3339(),
            "event": event,
            "lineage": id,
            "peer": peer,
        });
        let dir = self.handover_dir();
        let written = std::fs::create_dir_all(&dir).and_then(|()| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join(AUDIT))?;
            writeln!(file, "{line}")
        });
        if let Err(error) = written {
            tracing::warn!(%error, event, "could not write the hand-over audit log");
        }
    }

    /// Stores `record` for session `id`, then both copies of the marker.
    fn put_handover(&self, id: &str, record: &Record, event: &str) -> Result<(), String> {
        let _markers = marker_lock();
        // A check that could not be made at start is made before the markers are replaced.
        self.check_markers();
        save(&self.record_path(id), record).map_err(|error| error.to_string())?;
        self.write_markers()?;
        self.handover_audit(event, id, &record.peer);
        Ok(())
    }

    /// At start: the copies of the marker differing (or one missing) means the data folder was
    /// restored, and every session named by a record waits for the user.
    pub fn check_handover_restore(&self) {
        let _markers = marker_lock();
        self.check_markers();
    }

    fn check_markers(&self) {
        let Some(copies) = self.outside_markers() else {
            tracing::warn!(
                "the second copy of the hand-over marker cannot be read now; the restore check \
                 is made later"
            );
            return;
        };
        let inside = self.inside_marker();
        let present: Vec<&Marker> = copies.iter().flatten().collect();
        let differs = if present.is_empty() {
            restored(inside.as_ref(), None)
        } else {
            present
                .iter()
                .any(|copy| restored(inside.as_ref(), Some(copy)))
        };
        if !differs {
            return;
        }
        // Cut off between the two writes: the outside copy is the next marker of exactly the
        // records that are here, so only the inside write is missing.
        let next = Marker::after(inside.as_ref(), &self.marker_records());
        if !present.is_empty()
            && present
                .iter()
                .all(|copy| inside.as_ref() == Some(*copy) || **copy == next)
        {
            if let Err(error) = self.write_markers() {
                tracing::warn!(%error, "could not finish writing the hand-over marker");
            }
            return;
        }
        let mut held = self.restored_ids();
        for (id, record) in self.handover_records() {
            let ended = matches!(record.state, State::Far(Far::Tombstone(_)));
            if !ended && !held.contains(&id) {
                self.handover_audit("restored", &id, &record.peer);
                held.push(id);
            }
        }
        if held.is_empty() {
            return;
        }
        let written = serde_json::to_vec(&held)
            .map_err(std::io::Error::other)
            .and_then(|bytes| write_flushed(&self.handover_dir().join(RESTORED), &bytes));
        if let Err(error) = written {
            tracing::warn!(%error, "could not note the sessions a restore froze");
        }
    }

    /// Continues a session that runs elsewhere as a branch with a new id, owned here. On the far
    /// side the copy gets the tombstone `kept`; at home the record stays as it is.
    pub(crate) fn keep_handed_over(&self, id: &str) -> Result<String, String> {
        // A session handed to this computer is kept while it runs too: its home may be gone.
        let handed_here = matches!(
            load(&self.record_path(id)),
            Loaded::Record(Record {
                state: State::Far(Far::Active | Far::Frozen),
                ..
            })
        );
        if !handed_here && self.handover_refusal(id).is_none() {
            return Err("this session runs here; there is nothing to keep".into());
        }
        let Loaded::Record(mut record) = load(&self.record_path(id)) else {
            return Err("the record of who may run this session cannot be read".into());
        };
        let branch = self.branch_session(&BranchRequest {
            source: id.to_string(),
            at: None,
            title: None,
            comparison_id: None,
            worktree: false,
        })?;
        if matches!(record.state, State::Far(_)) {
            record.state = State::Far(Far::Tombstone(Ended::Kept));
            self.put_handover(id, &record, "kept")?;
        } else {
            self.handover_audit("branched", id, &record.peer);
            let mut branched = self.branched();
            branched.insert(id.to_string(), branch.session_id.clone());
            let written = serde_json::to_vec(&branched)
                .map_err(std::io::Error::other)
                .and_then(|bytes| write_flushed(&self.handover_dir().join(BRANCHED), &bytes));
            if let Err(error) = written {
                tracing::warn!(%error, "could not note the branch of a restored session");
            }
        }
        Ok(branch.session_id)
    }

    /// The one decision for every session a restore froze: each goes on as a branch.
    pub(crate) fn keep_all_handed_over(&self) -> Result<Vec<String>, String> {
        let _workspaces = self.handover_lock();
        let done = self.branched();
        let mut branches = Vec::new();
        let mut failed = Vec::new();
        for id in self.restored_ids() {
            // A session deleted since leaves its record behind: there is nothing to continue.
            if done.contains_key(&id)
                || !self.meta_path(&id).exists()
                || self.handover_refusal(&id).is_none()
            {
                continue;
            }
            match self.keep_handed_over(&id) {
                Ok(branch) => branches.push(branch),
                Err(why) => failed.push(format!("{id}: {why}")),
            }
        }
        if failed.is_empty() {
            Ok(branches)
        } else {
            Err(format!(
                "{} continued, but not these: {}",
                branches.len(),
                failed.join("; ")
            ))
        }
    }

    fn branched(&self) -> std::collections::BTreeMap<String, String> {
        std::fs::read(self.handover_dir().join(BRANCHED))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn handover_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        static DECIDING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        DECIDING.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What a record says about session `id`.
    pub(crate) fn handover_record(&self, id: &str) -> Loaded {
        if plain(id) {
            load(&self.record_path(id))
        } else {
            Loaded::Never
        }
    }

    /// Starts handing session `id` to `peer`: it freezes. Refused for a scheduled or workflow
    /// run, and where the marker cannot be kept twice.
    #[cfg(feature = "handover")]
    pub(crate) fn begin_handover(&self, id: &str, peer: &str) -> Result<(), String> {
        use crate::handover::{Epoch, Home, VERSION};

        let marks = self
            .placements
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map(|placement| placement.marks.clone())
            .ok_or_else(|| format!("no session {id}"))?;
        refuse_runs(&marks)?;
        if !plain(id) || self.handover_refusal(id).is_some() {
            return Err("this session does not run here".into());
        }
        let previous = match load(&self.record_path(id)) {
            Loaded::Record(record) => record.epoch,
            _ => Epoch::default(),
        };
        // Proves both places can be written before the session freezes.
        self.write_markers()?;
        let record = Record {
            version: VERSION,
            lineage: id.to_string(),
            epoch: previous.next(),
            peer: peer.to_string(),
            state: State::Home(Home::Preparing),
            bundle_sha256: String::new(),
            events: 0,
        };
        self.put_handover(id, &record, "preparing")
    }
}

/// Whether a hand-over still holds the session: it runs elsewhere, or was handed here.
pub(super) fn held(record: &Loaded) -> bool {
    let Loaded::Record(record) = record else {
        return false;
    };
    !matches!(
        record.state,
        State::Home(Home::Here) | State::Far(Far::Nothing | Far::Staged | Far::Tombstone(_))
    )
}

/// A run that a schedule or a workflow owns stays where that owner is.
#[cfg(any(test, feature = "handover"))]
fn refuse_runs(marks: &super::meta::SessionMarks) -> Result<(), String> {
    if marks.schedule.is_some() {
        return Err("it is a scheduled run, which cannot be handed over".into());
    }
    if marks.workflow.is_some() || marks.kind.as_deref() == Some("workflow") {
        return Err("it belongs to a workflow run, which cannot be handed over".into());
    }
    Ok(())
}

fn write_flushed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let partial = path.with_extension("new");
    let mut file = std::fs::File::create(&partial)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&partial, path)
}

/// On the computer the session was handed to, nothing at or below the hand-over point can be
/// rewound to. At home, no turn that ran elsewhere can.
fn rewind_refusal(
    far: bool,
    handed_events: u64,
    journal: &[u8],
    journal_bytes: u64,
) -> Option<&'static str> {
    let at = usize::try_from(journal_bytes)
        .unwrap_or(usize::MAX)
        .min(journal.len());
    let (before, after) = journal.split_at(at);
    if far {
        let lines = before.iter().filter(|byte| **byte == b'\n').count() as u64;
        return (lines <= handed_events).then_some(
            "this point is at or before the hand-over: rewind it on the computer it came from",
        );
    }
    let next = after
        .split(|byte| *byte == b'\n')
        .next()
        .unwrap_or_default();
    serde_json::from_slice::<serde_json::Value>(next)
        .is_ok_and(|line| !line["handover"].is_null())
        .then_some("that turn ran on another computer, and its files are not here to rewind with")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rewind_across_a_hand_over_is_refused() {
        let journal = b"{}\n{}\n{\"handover\":{\"epoch\":1}}\n";
        assert!(rewind_refusal(true, 2, journal, 3).is_some());
        assert!(rewind_refusal(true, 2, journal, 6).is_some());
        assert!(rewind_refusal(true, 2, journal, journal.len() as u64).is_none());
        assert!(rewind_refusal(false, 2, journal, 6).is_some());
        assert!(rewind_refusal(false, 2, journal, 3).is_none());
    }
    use crate::handover::{Epoch, Home, VERSION};

    fn daemon(home: &Path) -> std::sync::Arc<DaemonState> {
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        DaemonState::new(imperium_config::Paths::under(home), settings, None)
    }

    fn record(state: State) -> Record {
        Record {
            version: VERSION,
            lineage: "s1".into(),
            epoch: Epoch(1),
            peer: "server".into(),
            state,
            bundle_sha256: String::new(),
            events: 0,
        }
    }

    #[test]
    fn a_restored_folder_freezes_only_recorded_sessions() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        state.check_handover_restore();
        assert_eq!(state.handover_refusal("s1"), None);
        // Back home: the record says `here`, and both copies of the marker agree.
        state
            .put_handover("s1", &record(State::Home(Home::Here)), "returned")
            .unwrap();
        state.check_handover_restore();
        assert_eq!(state.handover_refusal("s1"), None);
        // An older data folder: its marker is not the one kept outside. It is two writes behind;
        // one write behind with the same records is a write cut off between its two copies.
        state
            .put_handover("s1", &record(State::Home(Home::Here)), "returned")
            .unwrap();
        std::fs::remove_file(state.handover_dir().join(MARKER)).unwrap();
        state.check_handover_restore();
        assert!(state.handover_refusal("s1").unwrap().contains("restored"));
        assert_eq!(state.handover_refusal("other"), None);
        assert!(
            state
                .delete_session("s1", false)
                .unwrap_err()
                .contains("restored")
        );
    }

    #[test]
    fn a_damaged_record_freezes_the_session() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        std::fs::create_dir_all(state.handover_dir()).unwrap();
        std::fs::write(state.record_path("s1"), "{").unwrap();
        assert!(state.handover_refusal("s1").is_some());
    }

    #[test]
    fn a_scheduled_or_workflow_run_is_not_handed_over() {
        let mut marks = super::super::meta::SessionMarks::default();
        assert!(refuse_runs(&marks).is_ok());
        marks.kind = Some("workflow".into());
        assert!(refuse_runs(&marks).unwrap_err().contains("workflow"));
    }
}
