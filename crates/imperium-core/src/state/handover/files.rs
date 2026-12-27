//! The project files of a hand-over (`handover.files`, off by default, apart from the
//! conversation). Home sends a scanned snapshot without history; the far side unpacks it into
//! the session's new workspace; what changed there comes back as the branch
//! `imperium/returned/<session>-<epoch>`, which reaches the user's folder only when they apply
//! it. Everything received is untrusted and is checked before anything is written.
//!
//! What is kept here lives in `<data>/handover/<session>.files`, which closing the far copy
//! does not remove.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::far::say;
use super::*;
use crate::checkpoints;
use crate::export::redaction::FinalScan;
use crate::handover::Epoch;
use crate::merge::{self, Outcome};
use crate::safe_git::{command, run, text};
use crate::wire_snapshot::{self, Limits, ReplayRequest, Replayed, Snapshot, Source, moved};

/// The most lines of a preview.
const MOST_SHOWN: usize = 200;

fn namespace(id: &str) -> String {
    format!("refs/imperium/handover/{id}")
}

/// What home remembers about the files it sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Sent {
    pub(crate) epoch: u64,
    pub(crate) top: PathBuf,
    /// The head the other computer started from.
    pub(crate) wire: String,
    /// Home's own commit of what was sent.
    pub(crate) kept: String,
    /// The repository's commit at the time.
    pub(crate) base: String,
    pub(crate) left_out: BTreeSet<String>,
    /// The end of the returned branch, once it is made.
    #[serde(default)]
    pub(crate) tip: Option<String>,
}

/// What the far side remembers about the files it got.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Got {
    pub(crate) root: PathBuf,
    pub(crate) wire: String,
    pub(crate) left_out: BTreeSet<String>,
    #[serde(default)]
    pub(crate) returned: Option<String>,
}

/// What became of the returned files, for the user and the conversation's notice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Report {
    pub(crate) summary: String,
    pub(crate) lines: Vec<String>,
}

impl Report {
    fn of(summary: impl Into<String>) -> Report {
        Report {
            summary: summary.into(),
            lines: Vec::new(),
        }
    }
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let folder = path.parent().ok_or("no folder")?;
    std::fs::create_dir_all(folder).map_err(say)?;
    let partial = path.with_extension("new");
    std::fs::write(&partial, serde_json::to_vec(value).map_err(say)?).map_err(say)?;
    std::fs::rename(&partial, path).map_err(say)
}

/// Whether `root` is the top of a Git repository with a commit: only such a folder's files go.
pub(crate) fn carries_files(root: &Path) -> bool {
    run(command(root).args(["rev-parse", "--show-toplevel"]))
        .is_ok_and(|top| checkpoints::same_folder(&text(&top), root))
        && run(command(root).args(["rev-parse", "--verify", "HEAD^{commit}"])).is_ok()
}

/// Builds the bundle of `top` for another computer. Secrets and what looks like them stay.
pub(crate) fn take(
    top: &Path,
    scratch: &Path,
    bundle: &Path,
    id: &str,
    known: crate::pack_scan::Known<'_>,
) -> Result<Snapshot, String> {
    std::fs::create_dir_all(scratch).map_err(say)?;
    wire_snapshot::take(&wire_snapshot::Request {
        top,
        scratch,
        bundle,
        namespace: &namespace(id),
        message: "Imperium hand-over",
        previous: None,
        source: Source::WorkingTree,
        keep: &BTreeSet::new(),
        guarded: &crate::state::merge::is_secret,
        known,
        limits: Limits::default(),
        #[cfg(test)]
        unfiltered: false,
    })
}

/// Remembers what was sent, with the commit the way back is merged against.
pub(crate) fn remember(
    dir: &Path,
    top: &Path,
    id: &str,
    epoch: Epoch,
    snapshot: &Snapshot,
) -> Result<(), String> {
    let _ = std::fs::remove_file(dir.join("returned.bundle"));
    let kept = moved::kept_base(top, dir, snapshot, &namespace(id))?;
    write_json(
        &dir.join("sent.json"),
        &Sent {
            epoch: epoch.0,
            top: top.to_path_buf(),
            wire: snapshot.commit.clone(),
            kept,
            base: snapshot.base.clone(),
            left_out: snapshot.left_out.iter().map(|l| l.path.clone()).collect(),
            tip: None,
        },
    )
}

/// Makes the returned branch from `returned.bundle` in `dir`. Never touches the work tree, the
/// index, HEAD or another branch. Repeating it gives the same commits.
pub(crate) fn make_branch(dir: &Path, id: &str, accept_held: bool) -> Result<Report, String> {
    let mut sent: Sent = read_json(&dir.join("sent.json")).ok_or("no files were sent")?;
    let bundle = dir.join("returned.bundle");
    if std::fs::metadata(&bundle).map_or(0, |found| found.len()) == 0 {
        return Ok(Report::of("no files changed there"));
    }
    let top = sent.top.clone();
    let replayed = wire_snapshot::replay(&ReplayRequest {
        top: &top,
        scratch: dir,
        bundle: &bundle,
        namespace: &namespace(id),
        wire: &sent.wire,
        base: &sent.kept,
        left_out: &sent.left_out,
        accept_held,
        limits: Limits::default(),
    })?;
    let made = match replayed {
        Replayed::Held(paths) => {
            return Ok(Report {
                summary: "these returned files change how Git behaves: nothing was written until \
                          you accept them (apply_held)"
                    .into(),
                lines: paths,
            });
        }
        Replayed::Done(made) => made,
    };
    let tip = made.last().cloned().unwrap_or_else(|| sent.kept.clone());
    let branch = format!("imperium/returned/{id}-{}", sent.epoch);
    let full = format!("refs/heads/{branch}");
    let have = run(command(&top).args(["rev-parse", "--verify", "--quiet", &full]))
        .ok()
        .map(|out| text(&out));
    match have {
        Some(have) if have != tip => {
            return Err(format!(
                "the branch {branch} holds other work: rename it first"
            ));
        }
        Some(_) => {}
        // The empty old value: only a branch that does not exist is written.
        None => {
            run(command(&top).args(["update-ref", &full, &tip, ""]))?;
        }
    }
    sent.tip = Some(tip);
    write_json(&dir.join("sent.json"), &sent)?;
    let mut summary = format!("returned files are on the branch {branch}");
    if run(command(&top).args(["merge-base", "--is-ancestor", &sent.base, "HEAD"])).is_err() {
        summary.push_str(
            "; the commit they started from is no longer in your history, so the branch starts \
             from the kept snapshot",
        );
    }
    Ok(Report::of(summary))
}

/// The three-way merge of the returned branch into the folder: shown, and written only with
/// `apply`. A conflict writes nothing; a file that changed meanwhile is never overwritten.
pub(crate) fn merge_back(dir: &Path, apply: bool) -> Result<Report, String> {
    let sent: Sent = read_json(&dir.join("sent.json")).ok_or("no files were sent")?;
    let tip = sent
        .tip
        .as_deref()
        .ok_or("there is no returned branch yet")?;
    let top = &sent.top;
    merge::require_git(top)?;
    let index = dir.join("index");
    let disk = merge::snapshot(top, &index)?;
    let committed = merge::as_committed(top, &disk, &index)?;
    let (tree, changed) = match merge::three_way(top, &sent.kept, &committed.commit, tip)? {
        Outcome::Conflicts(paths) => {
            return Ok(Report {
                summary: "these files changed both here and there: nothing was written; merge the \
                          returned branch yourself or leave it"
                    .into(),
                lines: paths,
            });
        }
        Outcome::Clean { tree, changed, .. } => (tree, changed),
    };
    if changed.is_empty() {
        return Ok(Report::of("the folder already has the returned changes"));
    }
    if !apply {
        return Ok(Report {
            summary: "apply would change these files in your folder".into(),
            lines: changed.into_iter().take(MOST_SHOWN).collect(),
        });
    }
    let merged = checkpoints::commit_files(top, &tree)?;
    let target = merge::onto_disk(&disk.files, &committed.files, &merged);
    let target = checkpoints::write_tree(top, &target, &index)?;
    let checked = merge::check(top, &disk.files, &target)?;
    Ok(Report {
        summary: "the returned changes are in your folder, uncommitted".into(),
        lines: merge::write(&checked)?,
    })
}

/// The lines of the far workspace that do not go home: everything but the files that are as the
/// returned commits (or, unchanged, the snapshot) have them.
pub(crate) fn not_returned(got: &Got, listed: Vec<String>) -> Vec<String> {
    let commit = got.returned.as_deref().unwrap_or(&got.wire);
    let same = moved::unchanged_since(&got.root, commit).unwrap_or_default();
    listed
        .into_iter()
        .filter(|line| {
            let name = line
                .rsplit_once(" (")
                .map_or(line.as_str(), |(name, _)| name);
            !same.contains(&name.replace('\\', "/"))
        })
        .collect()
}

impl DaemonState {
    pub(crate) fn handover_files_on(&self) -> bool {
        self.settings().handover.files
    }

    pub(crate) fn files_dir(&self, id: &str) -> PathBuf {
        self.handover_dir().join(format!("{id}.files"))
    }

    /// The known-secret look of this daemon for session `id`.
    pub(crate) fn file_scan(&self, id: &str) -> Result<FinalScan, String> {
        FinalScan::of_session(self, id).map_err(say)
    }

    pub(super) fn far_files(&self, id: &str) -> Option<Got> {
        read_json(&self.files_dir(id).join("got.json"))
    }

    /// Notes the paths home left out, with the last piece of its files.
    pub(super) fn far_keep_left_out(&self, id: &str, left_out: &[String]) -> Result<(), String> {
        write_json(&self.files_dir(id).join("left_out.json"), &left_out)
    }

    /// Unpacks the files home sent into the session's workspace, when any came. Repeatable.
    pub(super) fn far_unpack(&self, id: &str) -> Result<(), String> {
        let dir = self.files_dir(id);
        let bundle = dir.join("incoming.bundle");
        if !bundle.is_file() || self.far_files(id).is_some() {
            return Ok(());
        }
        if !self.handover_files_on() {
            return Err("this computer does not take project files".into());
        }
        let session = self.session(id).ok_or("the session is not running")?;
        let root = session.workspace().root().to_path_buf();
        let wire = moved::unpack(&root, &bundle)?;
        let left_out = read_json(&dir.join("left_out.json")).unwrap_or_default();
        write_json(
            &dir.join("got.json"),
            &Got {
                root,
                wire,
                left_out,
                returned: None,
            },
        )
    }

    /// Builds the bundle of what changed here, at `path`; an empty file when nothing did.
    pub(super) fn far_pack_back(&self, id: &str, path: &Path) -> Result<(), String> {
        let Some(mut got) = self.far_files(id) else {
            return std::fs::write(path, []).map_err(say);
        };
        let scan = self.file_scan(id)?;
        got.returned = moved::pack_back(
            &got.root,
            &self.files_dir(id),
            path,
            &got.wire,
            &got.left_out,
            &|bytes| scan.bytes_hold_secret(bytes),
        )?;
        if got.returned.is_none() {
            std::fs::write(path, []).map_err(say)?;
        }
        write_json(&self.files_dir(id).join("got.json"), &got)
    }

    /// The files of the folder that go along, as the preview shows them.
    pub(crate) fn home_files(&self, id: &str) -> Result<Option<(Snapshot, PathBuf)>, String> {
        let session = self.session(id).ok_or("the session is not running")?;
        let top = session.workspace().root().to_path_buf();
        if !carries_files(&top) {
            return Ok(None);
        }
        let dir = self.files_dir(id);
        let scan = self.file_scan(id)?;
        let snapshot = take(&top, &dir, &dir.join("outgoing.bundle"), id, &|bytes| {
            scan.bytes_hold_secret(bytes)
        })?;
        Ok(Some((snapshot, top)))
    }

    /// `handover.decide` for files that came back: `files`, `apply` or `apply_held`.
    pub(crate) fn returned_files(&self, id: &str, choice: &str) -> Result<Report, String> {
        if !self.handover_files_on() {
            return Err("handover.files is off".into());
        }
        let dir = self.files_dir(id);
        if !dir.join("returned.bundle").is_file() {
            return Err("no files came back for this session".into());
        }
        run_busy(self, id)?;
        match choice {
            "apply_held" => {
                let made = make_branch(&dir, id, true)?;
                let merged = merge_back(&dir, false)?;
                Ok(Report {
                    summary: format!("{}; {}", made.summary, merged.summary),
                    lines: merged.lines,
                })
            }
            "apply" => merge_back(&dir, true),
            _ => merge_back(&dir, false),
        }
    }
}

/// Files do not change while a turn runs here.
fn run_busy(state: &DaemonState, id: &str) -> Result<(), String> {
    match state.session(id) {
        Some(session) if state.turn_running(id, &session) => {
            Err("wait for the turn to end first".into())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests;
