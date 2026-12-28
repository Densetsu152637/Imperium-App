//! `packs.*`: the updates of outside instruction packs, reviewed in the app. Sources are added
//! and removed in the command line only. A fetch runs only when the user asks (`packs.check`),
//! and a version is pinned only on `packs.accept` with the hash of the version the user read.
//! Git and the files run on the blocking pool.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{
    PackAcceptParams, PackDiffParams, PackDiffResult, PackFileChange, PackFinding, PackNameParams,
    PackRow, PackVersion, PacksListParams, PacksListResult,
};
use imperium_workflow::update::{
    AcceptError, Area, Change, Diff, Finding, PackStore, PinnedSnapshot, Source, Sources,
    UpdateError, baseline, fetch,
};

use crate::DaemonState;

/// Lines of one file's diff that are sent when the caller did not ask for all of them.
const SHOWN_LINES: usize = 200;

/// Held around every read and change of a pack store in this process, so no reader sees a
/// half-staged version and no two writers of the pins cross. Never held across a fetch.
static STORE: Mutex<()> = Mutex::new(());

/// The packs, by data folder and name, that a call is changing now.
static BUSY: Mutex<BTreeSet<(PathBuf, String)>> = Mutex::new(BTreeSet::new());

/// One pack being changed; free again when dropped.
struct Busy((PathBuf, String));

impl Busy {
    fn take(state: &DaemonState, name: &str) -> Result<Busy, ErrorObject> {
        let key = (state.data_dir().to_path_buf(), name.to_string());
        if BUSY
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.clone())
        {
            Ok(Busy(key))
        } else {
            Err(refused(format!(
                "pack {name} is busy with another call; try again when it is done"
            )))
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

fn store_lock() -> MutexGuard<'static, ()> {
    STORE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn refused(message: String) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message)
}

fn failed(error: impl std::fmt::Display) -> ErrorObject {
    refused(error.to_string())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ErrorObject> + Send + 'static,
) -> Result<T, ErrorObject> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))?
}

fn sources(state: &DaemonState) -> Result<Sources, ErrorObject> {
    Sources::load(state.config_dir()).map_err(failed)
}

fn source_of(state: &DaemonState, name: &str) -> Result<Source, ErrorObject> {
    sources(state)?
        .get(name)
        .cloned()
        .ok_or_else(|| refused(format!("no pack source named {name}")))
}

/// The pinned version, when its files still match the pin.
fn pinned(store: &PackStore, name: &str) -> Option<PinnedSnapshot> {
    store.pinned_snapshot(name).ok().flatten()
}

fn row(store: &PackStore, name: &str, source: &Source) -> PackRow {
    let old = pinned(store, name);
    let pending = store
        .pending(name)
        .ok()
        .flatten()
        .map(|(pending, snapshot)| {
            let diff = Diff::between(old.as_ref().map(|found| &found.snapshot), &snapshot);
            let count = |loosening: bool| {
                let found = diff.findings.iter();
                found.filter(|f| f.loosening == loosening).count() as u32
            };
            PackVersion {
                loosening: Some(count(true)),
                notes: Some(count(false)),
                hash: pending.hash,
                commit: pending.commit,
            }
        });
    PackRow {
        name: name.to_string(),
        url: source.url.clone(),
        revision: source.revision.clone(),
        pinned: old.map(|found| PackVersion {
            hash: found.pin.hash,
            commit: found.pin.commit,
            loosening: None,
            notes: None,
        }),
        pending,
    }
}

pub(crate) async fn list(
    state: Arc<DaemonState>,
    _params: PacksListParams,
) -> Result<PacksListResult, ErrorObject> {
    blocking(move || {
        let sources = sources(&state)?;
        let store = PackStore::new(state.data_dir());
        let _lock = store_lock();
        let rows = sources
            .iter()
            .map(|(name, source)| row(&store, name, source))
            .collect();
        Ok(PacksListResult(rows))
    })
    .await
}

pub(crate) async fn check(
    state: Arc<DaemonState>,
    params: PackNameParams,
) -> Result<PackRow, ErrorObject> {
    let name = params.name;
    let source = source_of(&state, &name)?;
    let busy = Busy::take(&state, &name)?;
    blocking(move || {
        // Held until the fetch and the staging end, also when the caller has gone.
        let _busy = busy;
        let store = PackStore::new(state.data_dir());
        let (snapshot, commit) = fetch(&store, &source).map_err(failed)?;
        if snapshot.is_empty() {
            return Err(refused("the source has no files".into()));
        }
        let _lock = store_lock();
        let old = pinned(&store, &name);
        if old.is_some_and(|found| found.pin.hash == snapshot.hash()) {
            store.reject(&name).map_err(failed)?;
        } else {
            store
                .stage(&name, &source.url, &commit, &snapshot)
                .map_err(failed)?;
        }
        Ok(row(&store, &name, &source))
    })
    .await
}

pub(crate) async fn diff(
    state: Arc<DaemonState>,
    params: PackDiffParams,
) -> Result<PackDiffResult, ErrorObject> {
    blocking(move || {
        let name = params.name;
        source_of(&state, &name)?;
        let store = PackStore::new(state.data_dir());
        let _lock = store_lock();
        let (pending, snapshot) = store
            .pending(&name)
            .map_err(failed)?
            .ok_or_else(|| no_pending(&name))?;
        let (old, note) = baseline(&store, &name);
        let mut diff = Diff::between(old.as_ref().map(|found| &found.snapshot), &snapshot);
        // Without a comparison the review has to say so, as the command line does.
        diff.findings.extend(note);
        Ok(wire(pending.hash, diff, params.full.unwrap_or(false)))
    })
    .await
}

pub(crate) async fn accept(
    state: Arc<DaemonState>,
    params: PackAcceptParams,
) -> Result<PackRow, ErrorObject> {
    let name = params.name;
    let source = source_of(&state, &name)?;
    let busy = Busy::take(&state, &name)?;
    blocking(move || {
        let _busy = busy;
        let store = PackStore::new(state.data_dir());
        let _lock = store_lock();
        let (pending, _) = store
            .pending(&name)
            .map_err(failed)?
            .ok_or_else(|| no_pending(&name))?;
        // The whole hash, not a prefix: the app sends the one of the diff it showed.
        if pending.hash != params.hash {
            return Err(refused(format!(
                "that is not the pending version of {name}; nothing was changed. Read the \
                 update again"
            )));
        }
        store
            .accept(&name, &params.hash, params.loosening_confirmed)
            .map_err(|error| match error {
                AcceptError::Loosening => refused(
                    "this update has changes that may loosen what agents must do; nothing was \
                     changed. Read them, then accept again and confirm that you did"
                        .into(),
                ),
                AcceptError::Update(error @ UpdateError::Io(..)) => {
                    ErrorObject::new(codes::INTERNAL_ERROR, error.to_string())
                }
                error => failed(error),
            })?;
        Ok(row(&store, &name, &source))
    })
    .await
}

pub(crate) async fn reject(
    state: Arc<DaemonState>,
    params: PackNameParams,
) -> Result<PackRow, ErrorObject> {
    let name = params.name;
    let source = source_of(&state, &name)?;
    let busy = Busy::take(&state, &name)?;
    blocking(move || {
        let _busy = busy;
        let store = PackStore::new(state.data_dir());
        let _lock = store_lock();
        store.reject(&name).map_err(failed)?;
        Ok(row(&store, &name, &source))
    })
    .await
}

fn no_pending(name: &str) -> ErrorObject {
    refused(format!("{name} has no pending update; check it first"))
}

fn area_word(area: Area) -> &'static str {
    match area {
        Area::Manifest => "manifest",
        Area::Rules => "rules",
        Area::Prompts => "prompts",
        Area::Lessons => "lessons",
        Area::Other => "other",
    }
}

/// The diff as the protocol carries it: the files with findings that may loosen come first, and
/// every finding is kept. `full` sends every changed line.
fn wire(hash: String, diff: Diff, full: bool) -> PackDiffResult {
    let mut findings: BTreeMap<String, Vec<Finding>> = BTreeMap::new();
    for finding in diff.findings {
        findings
            .entry(finding.path.clone())
            .or_default()
            .push(finding);
    }
    let of = |found: Option<Vec<Finding>>| -> Vec<PackFinding> {
        found
            .unwrap_or_default()
            .into_iter()
            .map(|finding| PackFinding {
                line: None,
                text: finding.text,
                loosening: finding.loosening,
            })
            .collect()
    };
    let limit = if full { usize::MAX } else { SHOWN_LINES };
    let mut truncated = false;
    let mut files: Vec<PackFileChange> = diff
        .files
        .into_iter()
        .map(|file| {
            let total = file.removed.len() + file.added.len();
            truncated |= total > limit;
            // Both sides are shown when a file is shortened: neither gets less than half of
            // the limit while it has lines for it.
            let added = file
                .added
                .len()
                .min((limit / 2).max(limit.saturating_sub(file.removed.len())));
            let removed = file.removed.iter().take(limit - added);
            let lines: Vec<String> = removed
                .map(|line| format!("-{line}"))
                .chain(file.added.iter().take(added).map(|line| format!("+{line}")))
                .collect();
            PackFileChange {
                area: area_word(file.area).into(),
                change: match file.change {
                    Change::Added => "added",
                    Change::Removed => "removed",
                    Change::Changed => "changed",
                }
                .into(),
                findings: of(findings.remove(&file.path)),
                diff: lines.join("\n"),
                path: file.path,
            }
        })
        .collect();
    // A finding about a file that did not itself change still has to be read before accepting.
    for (path, found) in findings {
        let area = if path == "imperium-workflow.toml" {
            Area::Manifest
        } else {
            Area::Rules
        };
        files.push(PackFileChange {
            area: area_word(area).into(),
            change: "changed".into(),
            findings: of(Some(found)),
            diff: String::new(),
            path,
        });
    }
    files.sort_by_key(|file| !file.findings.iter().any(|finding| finding.loosening));
    PackDiffResult {
        hash,
        files,
        truncated,
    }
}
