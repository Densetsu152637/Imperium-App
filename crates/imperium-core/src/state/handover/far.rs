//! The far side of a hand-over: what another of the user's computers may ask about a session it
//! hands to this one. [`FarSide`] decides what a request changes; this stores the pieces, checks
//! the bundle as an import and settles the session's files.
//!
//! The bundle is untrusted: its journal is copied as it is, labels and untrusted flags included,
//! and the session's record is made up here, so nothing in it chooses a folder, a permission mode
//! or a grant.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use imperium_protocol::methods::{
    HANDOVER_PIECE_BYTES, HandoverState, HandoverStatusResult, UNSORTED_ENVIRONMENT,
};
use sha2::{Digest, Sha256};

use super::*;
use crate::bundle::{Since, import};
use crate::handover::{Epoch, FarSide, Request, VERSION};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent};

/// A staged copy that was not activated in this long holds no new work and is dropped.
const STAGED_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// The most bytes of one uploaded bundle.
const MOST_BYTES: u64 = 1 << 30;
/// The most lines of the list of what stays here.
const MOST_LISTED: usize = 1000;

/// The hash `close` must carry: of the list as the user was shown it.
pub(crate) fn list_sha256(lines: &[String]) -> String {
    Sha256::digest(lines.join("\n").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn wire(far: Far) -> HandoverState {
    match far {
        Far::Nothing => HandoverState::None,
        Far::Staged => HandoverState::Receiving,
        Far::Active => HandoverState::Active,
        Far::Frozen => HandoverState::Frozen,
        Far::Tombstone(Ended::NeverActivated) => HandoverState::Cancelled,
        Far::Tombstone(Ended::Returned) => HandoverState::Returned,
        Far::Tombstone(Ended::Kept) => HandoverState::Closed,
    }
}

/// Whether nothing in the folder `dir`, the folder included, changed within `age`.
fn older_than(dir: &Path, age: Duration) -> bool {
    let changed = |path: &Path| std::fs::metadata(path).and_then(|found| found.modified());
    let newest = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| changed(&entry.path()).ok())
        .chain(changed(dir).ok())
        .max();
    newest
        .and_then(|at| SystemTime::now().duration_since(at).ok())
        .is_some_and(|quiet| quiet > age)
}

pub(super) fn say(error: impl std::fmt::Display) -> String {
    format!("the hand-over could not be stored: {error}")
}

/// Appends the files below `folder`. False when some could not be listed.
fn list_folder(root: &Path, folder: &Path, skip_git: bool, lines: &mut Vec<String>) -> bool {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return false;
    };
    let mut whole = true;
    for entry in entries {
        let Ok(entry) = entry else {
            whole = false;
            continue;
        };
        if lines.len() >= MOST_LISTED {
            return false;
        }
        // A workspace with project files is a repository: its own folder is not work.
        if skip_git && entry.file_name() == ".git" {
            continue;
        }
        let path = entry.path();
        // Links are listed, never followed.
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => whole &= list_folder(root, &path, skip_git, lines),
            Ok(_) => {
                let size = entry.metadata().map_or(0, |found| found.len());
                let name = path.strip_prefix(root).unwrap_or(&path).display();
                lines.push(format!("{name} ({size} bytes)"));
            }
            Err(_) => whole = false,
        }
    }
    whole
}

/// The line that says the list is not all of it, so that an agreement covers that too.
const NOT_ALL: &str = "and more files that are not listed";

impl DaemonState {
    /// Whether this daemon takes hand-overs: a server whose operator turned it on in the file and
    /// named where the restore marker is kept.
    pub(crate) fn handover_accepts(&self) -> bool {
        let settings = self.settings();
        settings.daemon.server
            && settings.handover.accept
            && settings.handover.marker_file.is_some()
    }

    /// Where the pieces of a bundle wait, going either way.
    pub(super) fn stage_dir(&self, id: &str) -> PathBuf {
        self.handover_dir().join(format!("{id}.stage"))
    }

    fn check_id(id: &str) -> Result<(), String> {
        if plain(id) {
            Ok(())
        } else {
            Err("that is not a session id".into())
        }
    }

    /// The far side's record of `id`, after a staged copy that is too old was dropped. Only
    /// `staged` ever expires: no clock setting touches a session with work in it.
    fn far_record(&self, id: &str) -> Result<Option<Record>, String> {
        Self::check_id(id)?;
        let path = self.record_path(id);
        let mut record = match load(&path) {
            Loaded::Never => return Ok(None),
            Loaded::Unreadable => {
                return Err("the record of who may run this session cannot be read".into());
            }
            Loaded::Record(record) => record,
        };
        if !matches!(record.state, State::Far(_)) {
            return Err("this session is this computer's own, not one handed to it".into());
        }
        let old = std::fs::metadata(&path)
            .and_then(|found| found.modified())
            .ok()
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .is_some_and(|age| age > STAGED_FOR);
        if old && record.state == State::Far(Far::Staged) {
            record.state = State::Far(Far::Tombstone(Ended::NeverActivated));
            self.put_handover(id, &record, "expired")?;
            self.drop_pieces(id);
        }
        Ok(Some(record))
    }

    fn status_of(&self, record: Option<&Record>) -> HandoverStatusResult {
        let (state, computer) = match record {
            Some(Record {
                state: State::Far(far),
                peer,
                ..
            }) => (wire(*far), Some(peer.clone())),
            _ => (HandoverState::None, None),
        };
        HandoverStatusResult {
            state,
            computer,
            unreturned: Vec::new(),
            question: None,
            start_unavailable: false,
        }
    }

    pub(crate) fn far_state(&self, id: &str) -> Result<HandoverStatusResult, String> {
        let _lock = self.handover_lock();
        let record = self.far_record(id)?;
        Ok(self.status_of(record.as_ref()))
    }

    /// One piece of the bundle at `offset`. The last one is checked as an import and staged, which
    /// cannot run.
    pub(crate) fn far_put(
        &self,
        id: &str,
        peer: &str,
        epoch: Epoch,
        offset: u64,
        piece: &[u8],
        last: bool,
    ) -> Result<(), String> {
        let _lock = self.handover_lock();
        let record = self.far_record(id)?;
        let mut side = match &record {
            Some(Record {
                state: State::Far(state),
                epoch,
                ..
            }) => FarSide {
                state: *state,
                epoch: *epoch,
            },
            _ => FarSide::default(),
        };
        if side.receive(Request::Stage(epoch)).epoch != epoch || side.state != Far::Staged {
            return Err("this hand-over is old or the session already runs here".into());
        }
        if self.meta_path(id).exists() {
            return Err("a session with this id is here already".into());
        }
        if piece.len() as u64 > HANDOVER_PIECE_BYTES || offset + piece.len() as u64 > MOST_BYTES {
            return Err("the bundle or one of its pieces is too large".into());
        }
        if offset == 0 {
            let _ = std::fs::remove_dir_all(self.files_dir(id));
        }
        let dir = self.stage_dir(id);
        std::fs::create_dir_all(&dir).map_err(say)?;
        let path = dir.join("bundle.zip");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(say)?;
        let have = file.metadata().map_err(say)?.len();
        // A piece sent again overwrites itself; a gap is refused.
        if offset > have {
            return Err("a piece of the bundle is missing: send it again from the start".into());
        }
        file.set_len(offset).map_err(say)?;
        file.seek(SeekFrom::Start(offset)).map_err(say)?;
        std::io::Write::write_all(&mut file, piece).map_err(say)?;
        file.sync_all().map_err(say)?;
        drop(file);
        if !last {
            return Ok(());
        }
        let bundle = import::read(&path)?;
        if bundle.manifest.session_id != id {
            return Err("the bundle is of another session".into());
        }
        self.may_read_here(&bundle)?;
        let events = bundle
            .files
            .get("journal.jsonl")
            .map_or(0, |journal| journal.iter().filter(|b| **b == b'\n').count());
        let staged = Record {
            version: VERSION,
            lineage: id.to_string(),
            epoch,
            peer: peer.chars().filter(|c| !c.is_control()).take(100).collect(),
            state: State::Far(Far::Staged),
            bundle_sha256: bundle.sha256,
            events: events as u64,
        };
        self.put_handover(id, &staged, "staged")
    }

    /// One piece of the project files' bundle, only for a copy already staged and only with
    /// `handover.files` on here. The last piece carries the paths that were not sent.
    pub(crate) fn far_put_files(
        &self,
        id: &str,
        epoch: Epoch,
        offset: u64,
        piece: &[u8],
        last: bool,
        left_out: &[String],
    ) -> Result<(), String> {
        let _lock = self.handover_lock();
        if !self.handover_files_on() {
            return Err("this computer does not take project files".into());
        }
        let staged = self
            .far_record(id)?
            .is_some_and(|record| record.state == State::Far(Far::Staged) && record.epoch == epoch);
        if !staged || self.meta_path(id).exists() {
            return Err("files come only with a conversation that is being handed over".into());
        }
        if piece.len() as u64 > HANDOVER_PIECE_BYTES || offset + piece.len() as u64 > MOST_BYTES {
            return Err("the bundle or one of its pieces is too large".into());
        }
        let dir = self.files_dir(id);
        std::fs::create_dir_all(&dir).map_err(say)?;
        let partial = dir.join("incoming.part");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&partial)
            .map_err(say)?;
        if offset > file.metadata().map_err(say)?.len() {
            return Err("a piece of the bundle is missing: send it again from the start".into());
        }
        file.set_len(offset).map_err(say)?;
        file.seek(SeekFrom::Start(offset)).map_err(say)?;
        std::io::Write::write_all(&mut file, piece).map_err(say)?;
        file.sync_all().map_err(say)?;
        drop(file);
        if !last {
            return Ok(());
        }
        self.far_keep_left_out(id, left_out)?;
        std::fs::rename(&partial, dir.join("incoming.bundle")).map_err(say)
    }

    /// The model that will read a handed-over conversation here is the one its journal switched
    /// to, else this computer's default. A hosted one that was not already reading it is
    /// refused: nothing here may send the conversation somewhere new without the user.
    fn may_read_here(&self, bundle: &import::Checked) -> Result<(), String> {
        let journal = bundle.files.get("journal.jsonl").map(|bytes| &bytes[..]);
        let switched = String::from_utf8_lossy(journal.unwrap_or_default())
            .lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<AgentEvent>(line).ok())
            .find_map(|event| match event.event {
                SessionEvent::ModelChanged { to, .. } if event.agent_id == ROOT_AGENT => Some(to),
                _ => None,
            });
        // With no model at all the session waits for one.
        match self.resolve_model(switched.as_deref()) {
            Ok(model) if !model.local && !bundle.manifest.models.contains(&model.spec) => {
                Err(format!(
                    "the other computer would read the conversation with {}, a hosted model that \
                     has not read it: choose a local model or the session's own as its default",
                    model.spec
                ))
            }
            _ => Ok(()),
        }
    }

    /// `activate`, `release`, `cancel` and `freeze`: what [`FarSide`] makes of `request`. A
    /// request that is late or repeated changes nothing and is answered with where this side
    /// stands.
    pub(crate) fn far_request(
        &self,
        id: &str,
        request: Request,
    ) -> Result<HandoverStatusResult, String> {
        let _lock = self.handover_lock();
        let Some(mut record) = self.far_record(id)? else {
            if matches!(request, Request::Cancel(_)) {
                // An upload that stopped half way left its pieces and no record.
                self.drop_pieces(id);
                return Ok(self.status_of(None));
            }
            return Err("nothing was handed over under this id".into());
        };
        let State::Far(state) = record.state else {
            return Err("this session is this computer's own".into());
        };
        let mut side = FarSide {
            state,
            epoch: record.epoch,
        };
        side.receive(request);
        if side.state == state && side.epoch == record.epoch {
            return Ok(self.status_of(Some(&record)));
        }
        let event = match (state, side.state) {
            (Far::Staged, Far::Active) => {
                self.start_handed_over(id, &record)?;
                "activated"
            }
            (Far::Active, Far::Frozen) => {
                if let Some(session) = self.session(id) {
                    self.check_movable(&session, &self.placement(id))?;
                }
                "frozen"
            }
            (Far::Frozen, Far::Active) => "released",
            (_, Far::Tombstone(_)) => "cancelled",
            _ => "changed",
        };
        record.state = State::Far(side.state);
        record.epoch = side.epoch;
        self.put_handover(id, &record, event)?;
        if matches!(side.state, Far::Tombstone(_)) {
            self.drop_pieces(id);
        } else if state != Far::Active {
            // The pieces going either way are of an earlier step.
            let _ = std::fs::remove_dir_all(self.stage_dir(id));
        }
        Ok(self.status_of(Some(&record)))
    }

    /// Turns a staged bundle into a session in a workspace of its own, with this computer's
    /// default permissions. Repeating it after a crash writes the same files again.
    fn start_handed_over(&self, id: &str, record: &Record) -> Result<(), String> {
        let bundle = import::read(&self.stage_dir(id).join("bundle.zip"))?;
        if bundle.sha256 != record.bundle_sha256 {
            return Err("the staged bundle changed".into());
        }
        if self.session(id).is_some() {
            return self.far_unpack(id);
        }
        std::fs::create_dir_all(self.data_dir().join("sessions")).map_err(say)?;
        self.write_bundle_files(id, &bundle).map_err(say)?;
        let title: String = bundle
            .manifest
            .title
            .chars()
            .filter(|c| !c.is_control())
            .take(200)
            .collect();
        let meta = serde_json::json!({
            "title": title,
            "environment_id": UNSORTED_ENVIRONMENT,
            "own_folder": true,
        });
        super::super::meta::write_meta(&self.meta_path(id), &meta.to_string()).map_err(say)?;
        self.resume_from_meta(id, &meta, &self.journal_path(id), false)
            .map(drop)
            .map_err(|error| format!("the session could not be started here: {error}"))?;
        self.far_unpack(id)
    }

    /// The redaction report of what a hand-over would send.
    pub(super) fn handover_report(
        &self,
        id: &str,
    ) -> Result<imperium_protocol::methods::RedactionReport, String> {
        Ok(self.ask_bundle(id, true)?.report)
    }

    /// Writes the bundle of session `id`, redacted as any shared copy is, to `to`.
    pub(super) fn handover_bundle(&self, id: &str, to: &Path) -> Result<(), String> {
        self.ask_bundle(id, true)?;
        let made = self
            .ask_bundle(id, false)?
            .file
            .ok_or("no bundle was made")?;
        let _ = std::fs::remove_file(to);
        std::fs::rename(&made.path, to).map_err(say)
    }

    /// Writes what came after `base` to `to`: the way back.
    fn handover_bundle_since(&self, id: &str, base: &Since, to: &Path) -> Result<(), String> {
        let made = self
            .bundle_since(id, base)
            .map_err(|error| error.to_string())?;
        let _ = std::fs::remove_file(to);
        std::fs::rename(&made.path, to).map_err(say)
    }

    fn ask_bundle(
        &self,
        id: &str,
        dry_run: bool,
    ) -> Result<imperium_protocol::methods::SessionBundleResult, String> {
        let params: imperium_protocol::methods::SessionBundleParams =
            serde_json::from_value(serde_json::json!({"session_id": id, "dry_run": dry_run}))
                .map_err(say)?;
        self.bundle_whole(&params)
            .map_err(|error| error.to_string())
    }

    /// A piece of what goes back, built once at the frozen epoch.
    pub(crate) fn far_read(
        &self,
        id: &str,
        epoch: Epoch,
        offset: u64,
        files: bool,
    ) -> Result<(Vec<u8>, u64), String> {
        let _lock = self.handover_lock();
        let base = match self.far_record(id)? {
            Some(record) if record.state == State::Far(Far::Frozen) && record.epoch == epoch => {
                Since {
                    events: record.events,
                    base_sha256: record.bundle_sha256,
                }
            }
            _ => return Err("only a frozen session of this epoch is read back".into()),
        };
        let dir = self.stage_dir(id);
        let path = dir.join(if files {
            "return-files.bundle"
        } else {
            "return.zip"
        });
        if !path.is_file() {
            std::fs::create_dir_all(&dir).map_err(say)?;
            if files {
                self.far_pack_back(id, &path)?;
            } else {
                self.handover_bundle_since(id, &base, &path)?;
            }
        }
        let mut file = std::fs::File::open(&path).map_err(say)?;
        let size = file.metadata().map_err(say)?.len();
        file.seek(SeekFrom::Start(offset)).map_err(say)?;
        let mut piece = Vec::new();
        file.take(HANDOVER_PIECE_BYTES)
            .read_to_end(&mut piece)
            .map_err(say)?;
        Ok((piece, size))
    }

    /// The files of the workspace the hand-over made, which do not go back.
    fn stays_here(&self, id: &str) -> Vec<String> {
        let meta: serde_json::Value = std::fs::read_to_string(self.meta_path(id))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let mut lines = Vec::new();
        let mut whole = true;
        let got = self.far_files(id);
        if let Some(got) = &got {
            whole = list_folder(&got.root, &got.root, true, &mut lines);
        } else if meta["own_folder"] == true
            && let Some(folder) = meta["project_dir"].as_str().filter(|dir| !dir.is_empty())
            && Path::new(folder).exists()
        {
            whole = list_folder(Path::new(folder), Path::new(folder), false, &mut lines);
        }
        lines.sort();
        if let Some(got) = &got {
            lines = super::files::not_returned(got, lines);
        }
        if !whole {
            lines.push(NOT_ALL.to_string());
        }
        lines
    }

    pub(crate) fn far_unreturned(&self, id: &str) -> Result<HandoverStatusResult, String> {
        let _lock = self.handover_lock();
        let record = self.far_record(id)?;
        let mut status = self.status_of(record.as_ref());
        if record.is_some() {
            status.unreturned = self.stays_here(id);
        }
        Ok(status)
    }

    /// Erases a session whose work is home, after the user agreed to the current list. Only a
    /// session a hand-over made, frozen, at this epoch.
    pub(crate) fn far_close(
        &self,
        id: &str,
        epoch: Epoch,
        agreed: Option<&str>,
    ) -> Result<HandoverStatusResult, String> {
        let _lock = self.handover_lock();
        let Some(mut record) = self.far_record(id)? else {
            return Err("this session was not handed over to this computer".into());
        };
        // `kept` of this epoch too: the operator's erase may have stopped half way, and only a
        // close that finishes it may tell home that the copy is gone.
        let done = matches!(
            record.state,
            State::Far(Far::Tombstone(Ended::Returned | Ended::Kept))
        );
        if record.epoch != epoch || !(done || record.state == State::Far(Far::Frozen)) {
            return Err("only a frozen session of this epoch is closed".into());
        }
        if !done {
            if agreed != Some(list_sha256(&self.stays_here(id)).as_str()) {
                return Err("agree to the current list of what stays here first".into());
            }
            record.state = State::Far(Far::Tombstone(Ended::Returned));
            self.put_handover(id, &record, "closed")?;
        }
        // Also the retry after a crash between the tombstone and the erasing.
        self.erase_handed_over(id)?;
        self.drop_pieces(id);
        Ok(self.status_of(Some(&record)))
    }

    /// The operator's `erase`: drops a handed-over session here, whatever home does.
    pub(crate) fn far_erase(&self, id: &str) -> Result<(), String> {
        let _lock = self.handover_lock();
        let Some(mut record) = self.far_record(id)? else {
            return Err("this session was not handed over to this computer".into());
        };
        let ended = match record.state {
            State::Far(Far::Staged) => Ended::NeverActivated,
            State::Far(Far::Active | Far::Frozen) => Ended::Kept,
            // An erasing that failed or was cut off half way is finished.
            State::Far(Far::Tombstone(ended)) if self.has_session_files(id) => ended,
            _ => return Err("there is nothing left to erase".into()),
        };
        record.state = State::Far(Far::Tombstone(ended));
        self.put_handover(id, &record, "erased")?;
        self.erase_handed_over(id)?;
        self.drop_pieces(id);
        Ok(())
    }

    /// The staged conversation and the project files on their way either way.
    fn drop_pieces(&self, id: &str) {
        let _ = std::fs::remove_dir_all(self.stage_dir(id));
        let _ = std::fs::remove_dir_all(self.files_dir(id));
    }

    /// Deletes a handed-over session, loaded or only on disk.
    fn erase_handed_over(&self, id: &str) -> Result<(), String> {
        let path = self.meta_path(id);
        if path.exists() {
            if let Some(session) = self.session(id) {
                session.stop();
            } else if !self.is_archived(id) {
                let meta = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .ok_or("the record of the session cannot be read")?;
                self.remember_archived(id, &meta, &self.journal_path(id));
            }
            self.delete_session_frozen(id, false)?;
        }
        // The transcript: deleting a session keeps it, erasing must not. Runs without the meta
        // record too, to finish an erasing that was cut off.
        let mut left = Vec::new();
        self.sweep_erased(id, &mut left);
        if left.is_empty() {
            Ok(())
        } else {
            Err(format!("these could not be removed: {}", left.join("; ")))
        }
    }

    /// Drops what no call will come for: a staged copy that is too old, and the pieces of an
    /// upload that stopped before it left a record.
    pub(crate) fn sweep_handovers(&self) {
        self.check_handover_restore();
        let _lock = self.handover_lock();
        for (id, record) in self.handover_records() {
            if record.state == State::Far(Far::Staged)
                && let Err(error) = self.far_record(&id)
            {
                tracing::warn!(%error, "could not expire a staged hand-over");
            }
        }
        let Ok(entries) = std::fs::read_dir(self.handover_dir()) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(id) = name
                .strip_suffix(".stage")
                .or_else(|| name.strip_suffix(".files"))
            else {
                continue;
            };
            // Nothing will come for the pieces of an ended hand-over, or of one that stopped
            // before it left a record.
            let ended = matches!(
                load(&self.record_path(id)),
                Loaded::Record(Record {
                    state: State::Far(Far::Tombstone(_)),
                    ..
                })
            );
            if ended || (!self.record_path(id).exists() && older_than(&entry.path(), STAGED_FOR)) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// The operator's `list`: one line for each hand-over record.
    pub(crate) fn handover_lines(&self) -> Vec<String> {
        self.handover_records()
            .into_iter()
            .map(|(id, record)| format!("{id} {:?} with {}", record.state, record.peer))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon(home: &Path) -> std::sync::Arc<DaemonState> {
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        DaemonState::new(imperium_config::Paths::under(home), settings, None)
    }

    fn record(state: Far) -> Record {
        Record {
            version: VERSION,
            lineage: "s1".into(),
            epoch: Epoch(2),
            peer: "laptop".into(),
            state: State::Far(state),
            bundle_sha256: String::new(),
            events: 0,
        }
    }

    #[test]
    fn a_daemon_that_is_not_a_server_takes_nothing() {
        let home = tempfile::tempdir().unwrap();
        assert!(!daemon(home.path()).handover_accepts());
    }

    #[test]
    fn close_needs_the_frozen_epoch_and_the_current_list() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        assert!(state.far_close("s1", Epoch(2), None).is_err());
        state
            .put_handover("s1", &record(Far::Frozen), "frozen")
            .unwrap();
        let list = list_sha256(&[]);
        assert!(state.far_close("s1", Epoch(2), None).is_err());
        assert!(state.far_close("s1", Epoch(2), Some("other")).is_err());
        assert!(state.far_close("s1", Epoch(1), Some(&list)).is_err());
        let closed = state.far_close("s1", Epoch(2), Some(&list)).unwrap();
        assert_eq!(closed.state, HandoverState::Returned);
    }

    #[test]
    fn an_old_epoch_and_a_foreign_session_are_refused() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        state
            .put_handover("s1", &record(Far::Active), "activated")
            .unwrap();
        assert!(
            state
                .far_put("s1", "laptop", Epoch(1), 0, b"x", false)
                .is_err()
        );
        let same = state.far_request("s1", Request::Freeze(Epoch(1))).unwrap();
        assert_eq!(same.state, HandoverState::Active);
        assert!(
            state
                .far_request("other", Request::Activate(Epoch(1)))
                .is_err()
        );
        assert!(state.far_state("../s1").is_err());
    }

    #[test]
    fn a_session_no_hand_over_made_is_never_erased() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        let meta = state.meta_path("mine");
        std::fs::create_dir_all(meta.parent().unwrap()).unwrap();
        std::fs::write(&meta, "{}").unwrap();
        assert!(
            state
                .far_close("mine", Epoch(1), Some(&list_sha256(&[])))
                .is_err()
        );
        assert!(state.far_erase("mine").is_err());
        assert!(meta.exists());
    }

    #[test]
    fn a_cancelled_upload_leaves_no_pieces() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        state
            .far_put("s1", "home", Epoch(1), 0, b"piece", false)
            .unwrap();
        assert!(state.stage_dir("s1").exists());
        state.far_request("s1", Request::Cancel(Epoch(1))).unwrap();
        assert!(!state.stage_dir("s1").exists());
    }

    #[test]
    fn a_cut_list_says_so() {
        let folder = tempfile::tempdir().unwrap();
        for index in 0..=MOST_LISTED {
            std::fs::write(folder.path().join(index.to_string()), b"").unwrap();
        }
        let mut lines = Vec::new();
        assert!(!list_folder(
            folder.path(),
            folder.path(),
            false,
            &mut lines
        ));
        assert_eq!(lines.len(), MOST_LISTED);
    }

    #[test]
    fn a_session_that_is_not_loaded_can_be_erased() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        let record = Record {
            version: VERSION,
            lineage: "s2".into(),
            epoch: Epoch(1),
            peer: "home".into(),
            state: State::Far(Far::Active),
            bundle_sha256: String::new(),
            events: 0,
        };
        state.put_handover("s2", &record, "activated").unwrap();
        std::fs::create_dir_all(state.data_dir().join("sessions")).unwrap();
        std::fs::write(state.meta_path("s2"), r#"{"title":"t"}"#).unwrap();
        // Once with the meta record, once as an erasing that was cut off after it.
        for round in 0..2 {
            let sessions = state.data_dir().join("sessions");
            let journal = state.journal_path("s2");
            std::fs::write(&journal, "text").unwrap();
            std::fs::write(sessions.join("s2.turns.jsonl"), "text").unwrap();
            std::fs::create_dir_all(imperium_engine::segments_dir(&journal)).unwrap();
            for path in imperium_engine::conversation_files(&journal) {
                std::fs::write(path, "text").unwrap();
            }
            std::fs::create_dir_all(state.files_dir("s2")).unwrap();
            state.far_erase("s2").unwrap();
            assert!(!state.has_session_files("s2"), "round {round}");
            assert!(!state.files_dir("s2").exists(), "round {round}");
        }
    }

    #[test]
    fn a_cancel_and_the_sweep_drop_the_project_files_too() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        state
            .put_handover("s1", &record(Far::Staged), "staged")
            .unwrap();
        for dir in [state.stage_dir("s1"), state.files_dir("s1")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        state.far_request("s1", Request::Cancel(Epoch(2))).unwrap();
        assert!(!state.stage_dir("s1").exists());
        assert!(!state.files_dir("s1").exists());
        std::fs::create_dir_all(state.files_dir("s1")).unwrap();
        state.sweep_handovers();
        assert!(
            !state.files_dir("s1").exists(),
            "an ended hand-over keeps nothing"
        );
    }

    #[test]
    fn a_cut_off_marker_write_is_finished_and_an_older_copy_is_still_a_restore() {
        use crate::handover::Marker;
        use imperium_config::SecretStore as _;

        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        state
            .put_handover("s1", &record(Far::Active), "activated")
            .unwrap();
        let name = state.marker_secret().unwrap();
        // Only the outside copy of the next write made it to disk.
        let next = Marker::after(state.inside_marker().as_ref(), &state.marker_records());
        state
            .secrets
            .store(&name, &serde_json::to_string(&next).unwrap())
            .unwrap();
        state.check_handover_restore();
        assert!(state.restored_ids().is_empty());
        assert_eq!(state.inside_marker(), Some(next.clone()));
        // A copy further ahead means that the data folder went back.
        let later = Marker::after(Some(&next), &[]);
        state
            .secrets
            .store(&name, &serde_json::to_string(&later).unwrap())
            .unwrap();
        state.check_handover_restore();
        assert_eq!(state.restored_ids(), vec!["s1".to_string()]);
    }

    #[test]
    fn a_staged_copy_that_is_too_old_is_swept_with_its_pieces() {
        let home = tempfile::tempdir().unwrap();
        let state = daemon(home.path());
        state
            .put_handover("s1", &record(Far::Staged), "staged")
            .unwrap();
        for dir in [state.stage_dir("s1"), state.files_dir("s1")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let old = SystemTime::now() - STAGED_FOR - std::time::Duration::from_secs(3_600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(state.record_path("s1"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        state.sweep_handovers();
        assert!(!state.stage_dir("s1").exists());
        assert!(!state.files_dir("s1").exists());
        let expired = state.far_record("s1").unwrap().unwrap();
        assert_eq!(
            expired.state,
            State::Far(Far::Tombstone(Ended::NeverActivated))
        );
    }

    #[test]
    fn a_close_agrees_to_the_whole_of_a_cut_list() {
        let (home, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let state = daemon(home.path());
        state
            .put_handover("s1", &record(Far::Frozen), "frozen")
            .unwrap();
        std::fs::create_dir_all(state.data_dir().join("sessions")).unwrap();
        let meta = serde_json::json!({ "own_folder": true, "project_dir": folder.path() });
        std::fs::write(state.meta_path("s1"), meta.to_string()).unwrap();
        for index in 0..=MOST_LISTED {
            std::fs::write(folder.path().join(index.to_string()), b"").unwrap();
        }
        let mut shown = state.far_unreturned("s1").unwrap().unreturned;
        assert_eq!(shown.pop().as_deref(), Some(NOT_ALL));
        let cut = list_sha256(&shown);
        assert!(state.far_close("s1", Epoch(2), Some(&cut)).is_err());
    }
}
