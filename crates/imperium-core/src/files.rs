//! The file pane's access to a session's folders (`files.*`).
//!
//! A session's roots are exactly `Workspace::roots()` (its folders, or its worktrees when it
//! works in them) and `Workspace::scratch()`: not path grants, which are agents' permissions,
//! and not the other worktrees of a project, which belong to other sessions. When the daemon
//! creates a session it canonicalises each root once (a root that is itself a link is resolved
//! here) and records the folder's file identity with the session (`root_ids`). A root's
//! directory handle is opened on the first call that needs it, **without following a link at
//! any component**, so the check and the open are one step ([`open`]), and it must be the
//! folder that was recorded. Every file below it is opened through that held handle, which
//! refuses `..` past the root and links that leave it, so no check precedes an open.
//!
//! Open handles live in one LRU of [`MAX_HANDLES`] for the whole daemon, so loading hundreds
//! of sessions never approaches the file-descriptor limit; evicting a handle only costs a
//! re-open and a re-check. A session's handles are closed before it is archived or deleted
//! removes anything (on Windows an open handle would block the removal), and `files.*` is
//! refused for an archived session and for one that runs in a remote runtime.
//!
//! Agent deny rules do not apply here: they say what agents may touch, and this is the user's
//! viewer and editor. Only the `write` module writes, for the user's saves, and no agent tool reaches any
//! of it; the protocol methods are answered only to the user's own process, `files.write` only to
//! the desktop app (`rpc/files.rs`), because the files a session can reach are not all files its
//! agents may touch.

mod baseline;
mod judge;
mod list;
mod locate;
mod names;
mod open;
mod read;
mod stat;
mod write;

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use cap_std::fs::Dir;
use imperium_protocol::methods::{
    FILES_STAT_MAX, FileContent, FileNeeds, FileRoot, FileRootKind, FilesBaselineParams,
    FilesBaselineResult, FilesListParams, FilesListResult, FilesLocateParams, FilesLocateResult,
    FilesReadParams, FilesStatParams, FilesStatResult, FilesWriteConflict, SessionWorktree,
};
use imperium_tools::Workspace;
use serde::{Deserialize, Serialize};

use crate::state::DaemonState;
use open::OpenError;

pub use list::MAX_ENTRIES;
pub use read::{MAX_EDITABLE, MAX_IMAGE, MAX_TEXT};

/// Holds the file roots of some sessions shut (see [`FileService::pause`]) until dropped.
#[derive(Debug)]
pub struct FilesPause {
    paused: Vec<Arc<SessionFiles>>,
}

impl Drop for FilesPause {
    /// Reads open their directories again on demand.
    fn drop(&mut self) {
        for files in &self.paused {
            files.paused.store(false, Ordering::SeqCst);
        }
    }
}

/// Directory handles held open at once, across every session.
pub const MAX_HANDLES: usize = 64;
/// The longest a session's close waits for the reads in progress.
const CLOSE_WAIT: Duration = Duration::from_secs(3);

/// Why a file could not be listed or read.
#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    #[error("no running session {0}")]
    NoSession(String),
    #[error("session {0} is archived; its files are not shown")]
    Archived(String),
    #[error(
        "this session runs in a remote runtime; the file pane is only for sessions on this computer"
    )]
    Remote,
    #[error("the working folders are being moved; try again in a moment")]
    Moving,
    #[error("the session has no root {0}")]
    NoRoot(u32),
    #[error("{0}")]
    BadPath(String),
    #[error(
        "the folder {0} was replaced since the session started; start a new session to show it"
    )]
    Replaced(String),
    #[error("the folder {0} could not be identified when the session started ({1})")]
    Unidentified(String, String),
    #[error("{0}")]
    Unavailable(String),
    #[error("no such file")]
    Missing,
    #[error("the path leads outside the folder")]
    Outside,
    #[error("not a regular file (a folder, pipe, socket or device)")]
    NotAFile,
    #[error("could not open the file: {0}")]
    Open(String),
    #[error("could not read the file: {0}")]
    Io(io::Error),
    #[error("the read could not run: {0}")]
    Join(String),
    #[error("{0} files were named; at most 50 are answered at once")]
    TooMany(usize),
    /// A save that could never be written: too much text, an encoding the editor does not save.
    #[error("{0}")]
    BadSave(String),
    /// `files.write_enabled` is off.
    #[error("{}", SAVES_OFF)]
    SavesOff,
    /// A guarded file, whatever the user confirms.
    #[error("{0}")]
    Refused(String),
    #[error("{}", needs_text(.0))]
    Needs(FileNeeds),
    #[error("{}", conflict_text(.0))]
    Conflict(Box<FilesWriteConflict>),
    #[error("the file is being changed or held by something else; nothing was saved, try again")]
    Busy,
}

/// Why nothing is saved, and files are read as not writable, while `files.write_enabled` is off.
const SAVES_OFF: &str = "saving files is turned off (files.write_enabled)";

fn conflict_text(now: &FilesWriteConflict) -> &'static str {
    if now.deleted {
        "the file is not there any more; nothing was saved"
    } else {
        "the file changed since it was opened; nothing was saved"
    }
}

fn needs_text(needs: &FileNeeds) -> &'static str {
    match needs {
        FileNeeds::Secret => "this file holds secrets; confirm to save it",
        FileNeeds::Harness => {
            "this file changes what agents in this project run; confirm to save it"
        }
    }
}

/// A root as the session record keeps it: the folder as the workspace names it, the canonical
/// path it was resolved to and its file identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedRoot {
    pub folder: String,
    pub path: String,
    pub id: String,
}

/// One folder a session is to show, before it is identified.
#[derive(Debug, Clone)]
pub(crate) struct RootSpec {
    pub path: PathBuf,
    pub kind: FileRootKind,
}

/// The roots of a workspace: its folders (a worktree where the session works on one), then its
/// scratch folder. None for a remote runtime, whose folders are not on this machine.
pub(crate) fn roots_of(workspace: &Workspace, worktrees: &[SessionWorktree]) -> Vec<RootSpec> {
    if workspace.runtime().is_some() {
        return Vec::new();
    }
    let mut roots: Vec<RootSpec> = Vec::new();
    for path in workspace.roots() {
        let shown = imperium_tools::plain_path(path);
        let kind = if worktrees.iter().any(|tree| tree.path == shown) {
            FileRootKind::Worktree
        } else {
            FileRootKind::Folder
        };
        roots.push(RootSpec {
            path: path.to_path_buf(),
            kind,
        });
    }
    if let Some(scratch) = workspace.scratch() {
        roots.push(RootSpec {
            path: scratch.to_path_buf(),
            kind: FileRootKind::Scratch,
        });
    }
    roots
}

#[derive(Debug)]
enum RootState {
    Recorded {
        canonical: PathBuf,
        identity: String,
    },
    /// The folder could not be identified when the session started; the reason.
    Unrecorded(String),
}

#[derive(Debug)]
struct Root {
    folder: String,
    label: String,
    kind: FileRootKind,
    state: Mutex<RootState>,
    /// The identities of the git folders of the repository the root is in (found once).
    git_ids: std::sync::OnceLock<Vec<String>>,
}

impl Root {
    fn record(&self) -> Option<RecordedRoot> {
        match &*self.state.lock().unwrap_or_else(PoisonError::into_inner) {
            RootState::Recorded {
                canonical,
                identity,
            } => Some(RecordedRoot {
                folder: self.folder.clone(),
                path: canonical.to_str()?.to_owned(),
                id: identity.clone(),
            }),
            RootState::Unrecorded(_) => None,
        }
    }
}

/// One session's roots. Operations hold the read side of `running` while they run, and none
/// starts once `closed` is set, so closing waits for the reads in progress (a bounded time) and
/// nothing opens afterwards.
#[derive(Debug)]
struct SessionFiles {
    id: String,
    remote: bool,
    roots: Vec<Root>,
    closed: AtomicBool,
    /// Set while the working folders are being moved: nothing opens, so no handle holds the
    /// old place open (see [`FileService::pause`]).
    paused: AtomicBool,
    running: RwLock<()>,
}

impl SessionFiles {
    fn records(&self) -> Vec<RecordedRoot> {
        self.roots.iter().filter_map(Root::record).collect()
    }

    /// The canonical path each root was recorded with, by index.
    fn canonicals(&self) -> Vec<Option<PathBuf>> {
        self.roots
            .iter()
            .map(
                |root| match &*root.state.lock().unwrap_or_else(PoisonError::into_inner) {
                    RootState::Recorded { canonical, .. } => Some(canonical.clone()),
                    RootState::Unrecorded(_) => None,
                },
            )
            .collect()
    }
}

type Key = (String, u32);

/// The LRU of open directory handles, most recent first.
#[derive(Debug, Default)]
struct Handles {
    open: VecDeque<(Key, Arc<Dir>)>,
}

impl Handles {
    fn get(&mut self, key: &Key) -> Option<Arc<Dir>> {
        let at = self.open.iter().position(|(held, _)| held == key)?;
        let entry = self.open.remove(at)?;
        let dir = Arc::clone(&entry.1);
        self.open.push_front(entry);
        Some(dir)
    }

    fn insert(&mut self, key: Key, dir: Arc<Dir>) {
        self.open.retain(|(held, _)| *held != key);
        while self.open.len() >= MAX_HANDLES {
            self.open.pop_back();
        }
        self.open.push_front((key, dir));
    }
}

/// The daemon's file roots and the handles open on them.
#[derive(Debug, Default)]
pub struct FileService {
    sessions: Mutex<HashMap<String, Arc<SessionFiles>>>,
    handles: Mutex<Handles>,
    /// The daemon's own folders, by identity, for the guarded-target judgement.
    folders: judge::DaemonFolders,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl FileService {
    /// Directory handles open now (at most [`MAX_HANDLES`]).
    pub fn open_handles(&self) -> usize {
        locked(&self.handles).open.len()
    }

    fn session(&self, id: &str) -> Option<Arc<SessionFiles>> {
        locked(&self.sessions).get(id).cloned()
    }

    /// Takes a session's roots on (a session already known is closed first). A root with a
    /// record in `recorded` keeps it; any other is canonicalised and identified now. Returns the
    /// records to write to the session's record.
    pub(crate) fn register(
        &self,
        session_id: &str,
        remote: bool,
        specs: Vec<RootSpec>,
        recorded: &[RecordedRoot],
    ) -> Vec<RecordedRoot> {
        self.end_session(session_id);
        let mut roots: Vec<Root> = Vec::new();
        for spec in specs {
            let folder = imperium_tools::plain_path(&spec.path);
            if roots.iter().any(|root| root.folder == folder) {
                continue;
            }
            let state = match recorded.iter().find(|known| known.folder == folder) {
                Some(known) => RootState::Recorded {
                    canonical: PathBuf::from(&known.path),
                    identity: known.id.clone(),
                },
                None => identify(&spec.path),
            };
            roots.push(Root {
                label: label(&folder, spec.kind, &roots),
                folder,
                kind: spec.kind,
                state: Mutex::new(state),
                git_ids: std::sync::OnceLock::new(),
            });
        }
        let files = Arc::new(SessionFiles {
            id: session_id.to_owned(),
            remote,
            roots,
            closed: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            running: RwLock::new(()),
        });
        let records = files.records();
        locked(&self.sessions).insert(session_id.to_owned(), files);
        records
    }

    /// Closes a session's handles and forgets its roots. Nothing new opens from here on, and the
    /// reads in progress are waited for so that, when it returns, nothing of the session is open.
    ///
    /// The wait is short and bounded: a read holds a session for one file (at most a 1 MiB text
    /// read or a 10 MiB image), and this runs in the middle of archiving or deleting, which may
    /// be on an async worker, so it polls for at most [`CLOSE_WAIT`] and then goes on with a
    /// warning. A read it did not wait for keeps only its own handle until it ends.
    pub fn end_session(&self, session_id: &str) {
        let removed = locked(&self.sessions).remove(session_id);
        if let Some(files) = removed {
            files.closed.store(true, Ordering::SeqCst);
            let deadline = Instant::now() + CLOSE_WAIT;
            loop {
                match files.running.try_write() {
                    Ok(_idle) => break,
                    Err(std::sync::TryLockError::Poisoned(_)) => break,
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if Instant::now() >= deadline {
                            tracing::warn!(
                                session = session_id,
                                "a file read was still running when the session's file handles were closed"
                            );
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        }
        self.close_handles(session_id);
    }

    /// Closes a session's open directory handles; its roots stay known and reopen on the next
    /// read.
    pub fn close_handles(&self, session_id: &str) {
        locked(&self.handles)
            .open
            .retain(|((held, _), _)| held != session_id);
    }

    /// Stops the sessions' roots from opening and closes their handles, until the returned guard
    /// is dropped: a move of the working folders holds it while it stages the data, because on
    /// Windows a handle open on the old place blocks the move, and a read must not open one
    /// again in between. Reads meanwhile answer [`FilesError::Moving`].
    pub fn pause(&self, session_ids: &[String]) -> FilesPause {
        let paused: Vec<Arc<SessionFiles>> = session_ids
            .iter()
            .filter_map(|id| self.session(id))
            .collect();
        for files in &paused {
            files.paused.store(true, Ordering::SeqCst);
            self.close_handles(&files.id);
        }
        FilesPause { paused }
    }

    /// The directory handle of root `index`, opened now when it is not held.
    fn dir(&self, files: &SessionFiles, index: u32) -> Result<(Arc<Dir>, bool), FilesError> {
        let key = (files.id.clone(), index);
        if files.paused.load(Ordering::SeqCst) {
            return Err(FilesError::Moving);
        }
        if let Some(dir) = locked(&self.handles).get(&key) {
            return Ok((dir, false));
        }
        let root = files
            .roots
            .get(index as usize)
            .ok_or(FilesError::NoRoot(index))?;
        let mut state = locked(&root.state);
        // Another read may have opened it while this one waited.
        if let Some(dir) = locked(&self.handles).get(&key) {
            return Ok((dir, false));
        }
        let RootState::Recorded {
            canonical,
            identity,
        } = &mut *state
        else {
            let RootState::Unrecorded(why) = &*state else {
                unreachable!("not recorded");
            };
            return Err(FilesError::Unidentified(root.folder.clone(), why.clone()));
        };
        let replaced = || FilesError::Replaced(root.folder.clone());
        // The recorded path must still be its own canonical path: nothing in it became a link,
        // and no folder above it was swapped for one that leads elsewhere.
        match std::fs::canonicalize(&*canonical) {
            Ok(now) if now == *canonical => {}
            Ok(_) => return Err(replaced()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(replaced()),
            Err(error) => return Err(FilesError::Open(error.to_string())),
        }
        let dir = open::open_no_follow(canonical).map_err(|error| match error {
            OpenError::Link => replaced(),
            OpenError::Unavailable(why) => FilesError::Unavailable(why),
            OpenError::Io(error) if error.kind() == io::ErrorKind::NotFound => replaced(),
            OpenError::Io(error) => FilesError::Open(error.to_string()),
        })?;
        // A different folder at the same canonical path with no link in it (a remount whose
        // ids are not stable, a folder deleted and made again) is the same root: its identity
        // is recorded again. Anything else was refused above.
        let found = open::identity(&dir).map_err(|error| FilesError::Open(error.to_string()))?;
        let rerecorded = found != *identity;
        if rerecorded {
            *identity = found;
        }
        drop(state);
        write::sweep_leftovers(&dir);
        let dir = Arc::new(dir);
        {
            // Checked again under the handles' lock: a close or a pause that began while this
            // open ran has already swept the handles, so nothing may be added after it.
            let mut handles = locked(&self.handles);
            if files.closed.load(Ordering::SeqCst) {
                return Err(FilesError::Archived(files.id.clone()));
            }
            if files.paused.load(Ordering::SeqCst) {
                return Err(FilesError::Moving);
            }
            handles.insert(key, Arc::clone(&dir));
        }
        Ok((dir, rerecorded))
    }

    /// Runs `work` on root `index` of the session while no close can start; says whether a
    /// root's identity was recorded again (the session record then needs writing).
    fn with_root<T>(
        &self,
        files: &SessionFiles,
        index: u32,
        work: impl FnOnce(&Dir) -> Result<T, FilesError>,
    ) -> Result<(T, bool), FilesError> {
        let _running = files.running.read().unwrap_or_else(PoisonError::into_inner);
        if files.closed.load(Ordering::SeqCst) {
            return Err(FilesError::Archived(files.id.clone()));
        }
        if files.remote {
            return Err(FilesError::Remote);
        }
        let (dir, rerecorded) = self.dir(files, index)?;
        let value = work(&dir)?;
        Ok((value, rerecorded))
    }
}

impl FileService {
    /// Notes the daemon's folders: the ones no session's file may be below (`refused`) and the
    /// sessions' folders inside them (`allowed`). A folder not there yet is noted when it is.
    pub(crate) fn record_daemon_folders(&self, refused: &[PathBuf], allowed: &[PathBuf]) {
        self.folders.record(refused, allowed);
    }

    /// [`Self::with_root`] for work that judges what it opens: it also gets the root's recorded
    /// path and what the judgement needs.
    fn with_root_judged<T>(
        &self,
        files: &SessionFiles,
        index: u32,
        work: impl FnOnce(&Dir, &judge::Context<'_>) -> Result<T, FilesError>,
    ) -> Result<(T, bool), FilesError> {
        self.with_root(files, index, |dir| {
            let root = files
                .roots
                .get(index as usize)
                .ok_or(FilesError::NoRoot(index))?;
            let canonical = files
                .canonicals()
                .get(index as usize)
                .cloned()
                .flatten()
                .ok_or(FilesError::NoRoot(index))?;
            let plain = imperium_tools::file_locks::plain(&canonical);
            let git_ids = root.git_ids.get_or_init(|| judge::git_folder_ids(&plain));
            work(
                dir,
                &judge::Context {
                    folders: &self.folders,
                    git_ids,
                    root: &plain,
                },
            )
        })
    }
}

/// Canonicalises a root and records its identity, or says why it could not be.
fn identify(path: &Path) -> RootState {
    let unrecorded = |why: String| RootState::Unrecorded(why);
    let canonical = match std::fs::canonicalize(path) {
        Ok(canonical) => canonical,
        Err(error) => return unrecorded(error.to_string()),
    };
    if canonical.to_str().is_none() {
        return unrecorded("its path is not valid text".to_owned());
    }
    match open::open_no_follow(&canonical).map(|dir| open::identity(&dir)) {
        Ok(Ok(identity)) => RootState::Recorded {
            canonical,
            identity,
        },
        Ok(Err(error)) | Err(OpenError::Io(error)) => unrecorded(error.to_string()),
        Err(OpenError::Link) => unrecorded("a link is in its path".to_owned()),
        Err(OpenError::Unavailable(why)) => unrecorded(why),
    }
}

/// A short name for a root: its folder's name, numbered when two share one.
fn label(folder: &str, kind: FileRootKind, taken: &[Root]) -> String {
    let base = match kind {
        FileRootKind::Scratch => "Scratch".to_owned(),
        _ => Path::new(folder).file_name().map_or_else(
            || folder.to_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
    };
    let mut label = base.clone();
    let mut number = 1;
    while taken.iter().any(|root| root.label == label) {
        number += 1;
        label = format!("{base} ({number})");
    }
    label
}

impl DaemonState {
    /// The daemon's file roots and open directory handles.
    pub fn files(&self) -> &FileService {
        &self.files
    }

    /// Closes a session's file handles; before anything of the session is removed.
    pub(crate) fn end_session_files(&self, session_id: &str) {
        self.files.end_session(session_id);
    }

    /// `files.roots`: the folders the session's file pane may show.
    pub fn files_roots(&self, session_id: &str) -> Result<Vec<FileRoot>, FilesError> {
        let files = self.session_files(session_id)?;
        if files.remote {
            return Err(FilesError::Remote);
        }
        Ok(files
            .roots
            .iter()
            .enumerate()
            .map(|(index, root)| FileRoot {
                index: u32::try_from(index).unwrap_or(u32::MAX),
                label: root.label.clone(),
                path: root.folder.clone(),
                kind: root.kind,
            })
            .collect())
    }

    /// Notes the daemon's folders for the guarded-target judgement: `<data>` and `<config>`, and
    /// the folders of sessions inside them (`workspaces.root`, the worktree folders).
    fn record_daemon_folders(&self) {
        let data = self.paths().data_dir().to_path_buf();
        let mut allowed = vec![
            self.settings().workspaces.root(self.paths()),
            data.join("worktrees"),
        ];
        allowed.extend(
            self.environments()
                .list()
                .into_iter()
                .filter_map(|env| env.worktree_dir)
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
        );
        self.files
            .folders
            .record_gpu_recovery(&data.join(imperium_local::supervisor::GPU_RECOVERY_DIR));
        self.files
            .record_daemon_folders(&[data, self.paths().config_dir().to_path_buf()], &allowed);
    }

    /// `files.read`: one read of a file below one of the session's roots. A read with neither
    /// `offset` nor `length` of a text file of at most 4 MiB is the editable read (the whole
    /// file, from one handle, with its hash and whether a save would be accepted); any other is
    /// a page.
    pub async fn files_read(&self, params: FilesReadParams) -> Result<FileContent, FilesError> {
        let files = self.session_files(&params.session_id)?;
        let root = params.root;
        // Spelling first: a refused path never reaches the file system.
        names::components(&params.path)?;
        self.record_daemon_folders();
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            move || {
                let names = names::components(&params.path)?;
                if params.offset.is_none() && params.length.is_none() {
                    return service.with_root_judged(&files, params.root, |dir, context| {
                        let opened = judge::open(dir, context.root, &names)?;
                        if opened.file.is_none() {
                            return Err(FilesError::Missing);
                        }
                        let verdict = judge::judge(&opened, context);
                        read::read_whole(opened, &verdict)
                    });
                }
                let (offset, length) = (
                    params.offset.unwrap_or(0),
                    params.length.unwrap_or(MAX_TEXT),
                );
                service.with_root(&files, params.root, |dir| {
                    read::read(dir, &names, offset, length)
                })
            }
        };
        let (mut content, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        if content.writable && !self.settings().files.write_enabled {
            content.writable = false;
            content.write_refusal = Some(SAVES_OFF.to_owned());
            content.needs = None;
        }
        // The editor asks while this is false: the folder the file is read from is not trusted,
        // or was trusted by hand and not yet agreed to for language services.
        content.project_trusted = (!files.remote)
            .then(|| files.roots.get(root as usize))
            .flatten()
            .map(|found| {
                crate::project_trust::lang_consent(
                    self.paths(),
                    &self.settings(),
                    std::path::Path::new(&found.folder),
                )
            });
        Ok(content)
    }

    /// `files.stat`: whether up to 50 files exist and what identifies them now.
    pub async fn files_stat(&self, params: FilesStatParams) -> Result<FilesStatResult, FilesError> {
        let files = self.session_files(&params.session_id)?;
        if params.files.len() > FILES_STAT_MAX {
            return Err(FilesError::TooMany(params.files.len()));
        }
        for file in &params.files {
            names::components(&file.path)?;
        }
        self.record_daemon_folders();
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            move || {
                let mut rerecorded = false;
                let mut found = Vec::with_capacity(params.files.len());
                for file in &params.files {
                    let names = names::components(&file.path)?;
                    let (mut stat, again) =
                        service.with_root_judged(&files, file.root, |dir, context| {
                            stat::stat_one(dir, context.root, &names, params.with_hash)
                        })?;
                    stat.root = file.root;
                    stat.path.clone_from(&file.path);
                    rerecorded |= again;
                    found.push(stat);
                }
                Ok::<_, FilesError>((FilesStatResult { files: found }, rerecorded))
            }
        };
        let (result, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(result)
    }

    /// `files.baseline`: the file as it was at the session's last checkpoint (or `HEAD`).
    pub async fn files_baseline(
        &self,
        params: FilesBaselineParams,
    ) -> Result<FilesBaselineResult, FilesError> {
        let files = self.session_files(&params.session_id)?;
        names::components(&params.path)?;
        self.record_daemon_folders();
        let service = Arc::clone(&self.files);
        let state = self
            .this()
            .ok_or_else(|| FilesError::Unavailable("the daemon is stopping".to_owned()))?;
        let work = {
            let files = Arc::clone(&files);
            move || {
                let names = names::components(&params.path)?;
                let (final_path, rerecorded) =
                    service.with_root_judged(&files, params.root, |dir, context| {
                        match judge::open(dir, context.root, &names) {
                            Ok(opened) => Ok(Some(opened.final_path)),
                            // A new file, even in a folder that is not there yet, has no baseline.
                            Err(FilesError::Missing) => Ok(None),
                            Err(error) => Err(error),
                        }
                    })?;
                let found = match final_path {
                    Some(path) => baseline::baseline(&state, &files.id, &path),
                    None => FilesBaselineResult {
                        source: imperium_protocol::methods::BaselineSource::None,
                        text: None,
                        agent_changed_this_session: false,
                    },
                };
                Ok::<_, FilesError>((found, rerecorded))
            }
        };
        let (result, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(result)
    }

    /// `files.list`: the entries of one folder below one of the session's roots.
    pub async fn files_list(&self, params: FilesListParams) -> Result<FilesListResult, FilesError> {
        let files = self.session_files(&params.session_id)?;
        let path = params.path.unwrap_or_default();
        let show_ignored = params.show_ignored;
        names::components(&path)?;
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            move || {
                let names = names::components(&path)?;
                service.with_root(&files, params.root, |dir| {
                    let root = files
                        .canonicals()
                        .into_iter()
                        .nth(params.root as usize)
                        .flatten();
                    list::list(dir, root.as_deref(), &names, show_ignored)
                })
            }
        };
        let (listed, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(listed)
    }

    /// `files.locate`: the `{root, path}` of an absolute path, or one relative to the working
    /// folder, when it lies inside one of the session's roots.
    pub async fn files_locate(
        &self,
        params: FilesLocateParams,
    ) -> Result<FilesLocateResult, FilesError> {
        let files = self.session_files(&params.session_id)?;
        let service = Arc::clone(&self.files);
        let work = {
            let files = Arc::clone(&files);
            move || locate::locate(&service, &files, &params.path)
        };
        let (located, rerecorded) = tokio::task::spawn_blocking(work)
            .await
            .map_err(|error| FilesError::Join(error.to_string()))??;
        if rerecorded {
            self.record_root_ids(&files.id, &files.records());
        }
        Ok(located)
    }

    fn session_files(&self, session_id: &str) -> Result<Arc<SessionFiles>, FilesError> {
        match self.files.session(session_id) {
            Some(files) => Ok(files),
            None if self.is_archived(session_id) => {
                Err(FilesError::Archived(session_id.to_owned()))
            }
            None => Err(FilesError::NoSession(session_id.to_owned())),
        }
    }
}

/// Hooks for tests; only the `testing` feature has them.
#[cfg(feature = "testing")]
pub mod testing {
    /// Makes every Linux root open on the calling thread answer as a host without `openat2`
    /// would (and stop doing so). It is per thread, so a test sets it and opens on its own thread.
    pub fn refuse_openat2(refused: bool) {
        super::open::testing::set(refused);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// A host whose `openat2` is refused (an old kernel, a container's seccomp filter) shows no
    /// files: the open fails closed with a clear error and never falls back to one that follows
    /// links.
    #[test]
    fn a_host_without_openat2_gets_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let service = FileService::default();
        let records = service.register(
            "s",
            false,
            vec![RootSpec {
                path: dir.path().to_path_buf(),
                kind: FileRootKind::Folder,
            }],
            &[],
        );
        assert_eq!(records.len(), 1);
        let files = service.session("s").unwrap();
        testing::refuse_openat2(true);
        let refused = service.with_root(&files, 0, |_| Ok(()));
        testing::refuse_openat2(false);
        let error = refused.unwrap_err();
        assert!(matches!(error, FilesError::Unavailable(_)), "{error}");
        assert!(error.to_string().contains("openat2"));
        assert_eq!(service.open_handles(), 0);
        service.with_root(&files, 0, |_| Ok(())).unwrap();
    }
}

/// What the folder at `path` is (links and junctions followed), in the form `open::identity`
/// gives; `None` when it cannot be opened or the file system names no identity.
pub(crate) fn folder_identity(path: &std::path::Path) -> Option<String> {
    let dir = cap_std::fs::Dir::open_ambient_dir(path, cap_std::ambient_authority()).ok()?;
    open::identity(&dir).ok()
}
