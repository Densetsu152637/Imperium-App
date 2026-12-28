//! Git-based checkpoints of a session's files, and rewinding to them.
//!
//! Before each root turn, the files of every git repository the session's folders are in are
//! listed and hashed into the repository's object store; after the turn they are listed again,
//! and when anything changed, the "before" state is kept as a commit on a private ref,
//! `refs/imperium/checkpoints/<session>/<n>`, whose parent is HEAD as it was. A checkpoint holds
//! every file git would see: tracked files and untracked ones that are not ignored, byte for
//! byte (no filters). The repository's index, HEAD, and branches are never touched: the commit
//! is built in a temporary index of the daemon's own with plumbing commands, run through
//! [`crate::safe_git`] so nothing a repository's config names runs in the daemon.
//!
//! Each checkpoint's record (`<data>/sessions/<id>.checkpoints/<n>.json`) links it to the
//! journal (its length when the turn started) and keeps the root conversation as it was, so
//! the conversation can be rewound too ([`rewind`]). Folders outside git, and sessions whose
//! folders are on another machine, have no checkpoints.

use imperium_api::time::unix_ms;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use imperium_engine::CheckpointError;
use imperium_protocol::methods::{
    CheckpointRepo, RewindMode, SESSION_CHECKPOINT, SessionCheckpoint, SessionCheckpointParams,
    SessionCheckpointsResult, SessionRewindParams, SessionRewindResult,
};
use imperium_protocol::session::{ROOT_AGENT, SessionEvent};
use serde::{Deserialize, Serialize};

use crate::safe_git::{self, command, run, run_with_input, text};
use crate::state::DaemonState;
use imperium_tools::file_locks;

/// Where checkpoint refs live in a repository.
pub(crate) const REF_PREFIX: &str = "refs/imperium/checkpoints";

/// Files changed this recently are hashed again next time even when their size and time match
/// (a write in the same clock tick would not change them).
const RACY: Duration = Duration::from_secs(2);

/// One file as git would store it: its mode (`100644`, `100755`, `120000`, or `160000` for a
/// submodule) and its blob (or commit) id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) mode: String,
    pub(crate) sha: String,
}

/// A working tree's files by path (relative, `/`-separated).
pub(crate) type Files = BTreeMap<String, Entry>;

/// Blob ids of files already hashed, by path, size, and modification time, so unchanged files
/// are not read again.
#[derive(Debug, Default, Clone)]
pub(crate) struct HashCache(HashMap<String, (u64, u128, String)>);

/// The non-empty NUL-separated records of git's `-z` output that are valid UTF-8.
fn nul_records(out: &[u8]) -> impl Iterator<Item = &str> {
    out.split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .filter_map(|record| std::str::from_utf8(record).ok())
}

/// Whether the recorded repository root `recorded` is the folder `top`.
pub(crate) fn same_folder(recorded: &str, top: &Path) -> bool {
    let (recorded, top) = (Path::new(recorded), top);
    if cfg!(any(windows, target_os = "macos")) {
        recorded.to_string_lossy().to_lowercase() == top.to_string_lossy().to_lowercase()
    } else {
        recorded == top
    }
}

/// Whether a path from git is a plain relative path inside the working tree.
pub(crate) fn safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('"')
        && !path.contains('\n')
        && Path::new(path)
            .components()
            .all(|component| match component {
                Component::Normal(name) => !name.to_string_lossy().eq_ignore_ascii_case(".git"),
                _ => false,
            })
}

/// The files git would see in the working tree at `top`: tracked files that exist and untracked
/// files that are not ignored, each hashed into the object store as it is.
pub(crate) fn working_files(top: &Path, cache: &mut HashCache) -> Result<Files, String> {
    scan_files(top, cache, &Scan::default()).map(|scanned| scanned.files)
}

/// How many files `hash-object` is given at a time: the scan looks at its deadline and its
/// count of changes between batches.
const BATCH: usize = 256;

/// New files larger than this are not hashed when the turn's changes are listed.
const LARGE_FILE: u64 = 8 * 1024 * 1024;

/// What [`scan_files`] may do. The default is what a checkpoint does: hash every file into the
/// object store.
#[derive(Default)]
pub(crate) struct Scan<'a> {
    /// Only compute ids (`hash-object` without `-w`): the repository is not written to.
    read_only: bool,
    /// Gives up (an error) when this passes between batches of files.
    deadline: Option<std::time::Instant>,
    /// The files as they were: with `stop_after`, the scan ends once more files than that
    /// differ from them, and a new file over [`LARGE_FILE`] is not hashed.
    before: Option<&'a Files>,
    stop_after: usize,
}

/// The files [`scan_files`] found.
pub(crate) struct Scanned {
    pub(crate) files: Files,
    /// New files over the size limit, which are in `files` without an id.
    pub(crate) large: BTreeSet<String>,
    /// The scan stopped early: `files` is missing some of the working tree.
    pub(crate) truncated: bool,
}

pub(crate) fn scan_files(
    top: &Path,
    cache: &mut HashCache,
    scan: &Scan<'_>,
) -> Result<Scanned, String> {
    // With a deadline every git call is bounded by it: the child is killed when it passes.
    let git = |command: &mut std::process::Command, input: Option<Vec<u8>>| match scan.deadline {
        Some(deadline) => safe_git::run_until(command, input, deadline),
        None => match input {
            Some(input) => run_with_input(command, input),
            None => run(command),
        },
    };
    let staged = git(command(top).args(["ls-files", "-z", "--stage"]), None)?;
    // The first stage entry of a path wins (a conflicted path lists several).
    let tracked: HashMap<String, Entry> = nul_records(&staged)
        .filter_map(|record| {
            let (meta, path) = record.split_once('\t')?;
            let mut parts = meta.split(' ');
            let (mode, sha) = (parts.next()?, parts.next()?);
            Some((
                path.to_string(),
                Entry {
                    mode: mode.to_string(),
                    sha: sha.to_string(),
                },
            ))
        })
        .fold(HashMap::new(), |mut tracked, (path, entry)| {
            tracked.entry(path).or_insert(entry);
            tracked
        });
    let others = git(
        command(top).args(["ls-files", "-z", "--others", "--exclude-standard"]),
        None,
    )?;
    let paths: BTreeSet<String> = tracked
        .keys()
        .cloned()
        .chain(
            nul_records(&others)
                .filter(|path| !path.ends_with('/'))
                .map(str::to_string),
        )
        .collect();
    let now = SystemTime::now();
    let mut files = Files::new();
    let mut to_hash: Vec<(String, String, u64, u128, bool)> = Vec::new();
    let mut links: Vec<(String, Vec<u8>)> = Vec::new();
    let mut large = BTreeSet::new();
    for path in paths {
        let known = tracked.get(&path);
        if let Some(entry) = known.filter(|entry| entry.mode == "160000") {
            // A submodule: its commit as recorded; its own files are its own repository's.
            files.insert(path, entry.clone());
            continue;
        }
        if !safe_relative(&path) {
            continue;
        }
        let full = top.join(&path);
        // A path under a linked folder could lead out of the working tree; it is not read.
        if !no_links_between(top, &full) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            if let Ok(target) = std::fs::read_link(&full) {
                links.push((path, link_bytes(&target)));
            }
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let mode = file_mode(&meta, known.map(|entry| entry.mode.as_str()));
        let modified = meta.modified().ok();
        let mtime = modified
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |since| since.as_nanos());
        if let Some((len, time, sha)) = cache.0.get(&path)
            && *len == meta.len()
            && *time == mtime
            && mtime != 0
        {
            files.insert(
                path,
                Entry {
                    mode,
                    sha: sha.clone(),
                },
            );
            continue;
        }
        if let Some(before) = scan.before
            && meta.len() > LARGE_FILE
            && known.is_none()
            && !before.contains_key(&path)
        {
            large.insert(path.clone());
            files.insert(
                path,
                Entry {
                    mode,
                    sha: String::new(),
                },
            );
            continue;
        }
        let settled = modified
            .and_then(|time| now.duration_since(time).ok())
            .is_some_and(|age| age > RACY);
        to_hash.push((path, mode, meta.len(), mtime, settled));
    }
    let differs = |files: &Files, path: &str| {
        scan.before
            .is_some_and(|before| before.get(path) != files.get(path))
    };
    let mut changed = files.keys().filter(|path| differs(&files, path)).count();
    let hash_flags: &[&str] = if scan.read_only {
        &["hash-object", "--no-filters"]
    } else {
        &["hash-object", "-w", "--no-filters"]
    };
    let mut truncated = false;
    for batch in to_hash.chunks(BATCH) {
        if scan
            .deadline
            .is_some_and(|deadline| std::time::Instant::now() > deadline)
        {
            return Err("the files could not be compared in time".into());
        }
        if scan.before.is_some() && changed > scan.stop_after {
            truncated = true;
            break;
        }
        let input: Vec<u8> = batch
            .iter()
            .flat_map(|(path, ..)| path.bytes().chain(std::iter::once(b'\n')))
            .collect();
        let out = run_with_input(command(top).args(hash_flags).arg("--stdin-paths"), input)?;
        let out = String::from_utf8_lossy(&out);
        let shas: Vec<&str> = out.lines().collect();
        if shas.len() != batch.len() {
            return Err("git hash-object returned the wrong number of ids".into());
        }
        for ((path, mode, len, mtime, settled), sha) in batch.iter().zip(shas) {
            if *settled && !scan.read_only {
                cache
                    .0
                    .insert(path.clone(), (*len, *mtime, sha.to_string()));
            }
            files.insert(
                path.clone(),
                Entry {
                    mode: mode.clone(),
                    sha: sha.to_string(),
                },
            );
            if differs(&files, path) {
                changed += 1;
            }
        }
    }
    if !truncated {
        for (path, target) in links {
            let out = run_with_input(command(top).args(hash_flags).arg("--stdin"), target)?;
            files.insert(
                path,
                Entry {
                    mode: "120000".into(),
                    sha: text(&out),
                },
            );
        }
    }
    Ok(Scanned {
        files,
        large,
        truncated,
    })
}

#[cfg(unix)]
fn file_mode(meta: &std::fs::Metadata, _tracked: Option<&str>) -> String {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 != 0 {
        "100755".into()
    } else {
        "100644".into()
    }
}

/// Windows has no executable bit: a tracked file keeps the mode git has for it.
#[cfg(not(unix))]
fn file_mode(_meta: &std::fs::Metadata, tracked: Option<&str>) -> String {
    match tracked {
        Some("100755") => "100755".into(),
        _ => "100644".into(),
    }
}

#[cfg(unix)]
fn link_bytes(target: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    target.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn link_bytes(target: &Path) -> Vec<u8> {
    target.to_string_lossy().replace('\\', "/").into_bytes()
}

/// Writes `files` as a tree object, through a temporary index at `index` (never the
/// repository's own), returning the tree's id.
pub(crate) fn write_tree(top: &Path, files: &Files, index: &Path) -> Result<String, String> {
    let _ = std::fs::remove_file(index);
    let input: Vec<u8> = files
        .iter()
        .flat_map(|(path, entry)| {
            format!("{} {}\t{path}", entry.mode, entry.sha)
                .into_bytes()
                .into_iter()
                .chain(std::iter::once(0))
        })
        .collect();
    let result = run_with_input(
        command(top)
            .env("GIT_INDEX_FILE", index)
            .args(["update-index", "-z", "--index-info"]),
        input,
    )
    .and_then(|_| run(command(top).env("GIT_INDEX_FILE", index).arg("write-tree")));
    let _ = std::fs::remove_file(index);
    result.map(|out| text(&out))
}

/// Makes a commit of `tree` (with `parent`, when there is one), not on any branch.
pub(crate) fn commit_tree(
    top: &Path,
    tree: &str,
    parent: Option<&str>,
    message: &str,
) -> Result<String, String> {
    let mut git = command(top);
    git.args(["commit-tree", "--no-gpg-sign", "-m", message]);
    if let Some(parent) = parent {
        git.args(["-p", parent]);
    }
    git.arg(tree)
        .env("GIT_AUTHOR_NAME", "Imperium")
        .env("GIT_AUTHOR_EMAIL", "imperium@localhost")
        .env("GIT_COMMITTER_NAME", "Imperium")
        .env("GIT_COMMITTER_EMAIL", "imperium@localhost");
    run(&mut git).map(|out| text(&out))
}

/// The files in commit `commit`'s tree.
pub(crate) fn commit_files(top: &Path, commit: &str) -> Result<Files, String> {
    let out = run(command(top).args(["ls-tree", "-r", "-z", "--full-tree", commit]))?;
    Ok(nul_records(&out)
        .filter_map(|record| {
            let (meta, path) = record.split_once('\t')?;
            let parts: Vec<&str> = meta.split(' ').collect();
            let [mode, _kind, sha] = parts[..] else {
                return None;
            };
            Some((
                path.to_string(),
                Entry {
                    mode: mode.to_string(),
                    sha: sha.to_string(),
                },
            ))
        })
        .collect())
}

/// A blob's contents, as stored.
pub(crate) fn blob(top: &Path, sha: &str) -> Result<Vec<u8>, String> {
    run(command(top).args(["cat-file", "blob", sha]))
}

/// Whether every folder between `top` and `full` is a real folder (not a link that could lead
/// out of the working tree).
fn no_links_between(top: &Path, full: &Path) -> bool {
    let Ok(inside) = full.strip_prefix(top) else {
        return false;
    };
    let mut at = top.to_path_buf();
    let mut components: Vec<_> = inside.components().collect();
    components.pop();
    for component in components {
        at.push(component);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => return false,
            _ => {}
        }
    }
    true
}

/// Writes one file of a checkpoint (or of a reviewed change) into the working tree.
pub(crate) fn write_file(top: &Path, path: &str, entry: &Entry) -> Result<PathBuf, String> {
    if !safe_relative(path) {
        return Err(format!("{path}: not a path inside the repository"));
    }
    let full = top.join(path);
    if !no_links_between(top, &full) {
        return Err(format!("{path}: a folder on its way is a link"));
    }
    let contents = blob(top, &entry.sha)?;
    match std::fs::symlink_metadata(&full) {
        Ok(meta) if meta.is_dir() => std::fs::remove_dir(&full)
            .map_err(|error| format!("{path}: a folder is in the way: {error}"))?,
        // Removed rather than written through: it may be a link.
        Ok(_) => std::fs::remove_file(&full).map_err(|error| format!("{path}: {error}"))?,
        Err(_) => {}
    }
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("{path}: {error}"))?;
    }
    #[cfg(unix)]
    if entry.mode == "120000" {
        use std::os::unix::ffi::OsStrExt;
        let target = std::ffi::OsStr::from_bytes(&contents);
        std::os::unix::fs::symlink(target, &full).map_err(|error| format!("{path}: {error}"))?;
        return Ok(full);
    }
    std::fs::write(&full, &contents).map_err(|error| format!("{path}: {error}"))?;
    #[cfg(unix)]
    if entry.mode == "100755" {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&full, std::fs::Permissions::from_mode(0o755));
    }
    Ok(full)
}

/// Removes one file from the working tree, and the folders it leaves empty.
pub(crate) fn remove_file(top: &Path, path: &str) -> Result<PathBuf, String> {
    if !safe_relative(path) {
        return Err(format!("{path}: not a path inside the repository"));
    }
    let full = top.join(path);
    if !no_links_between(top, &full) {
        return Err(format!("{path}: a folder on its way is a link"));
    }
    std::fs::remove_file(&full).map_err(|error| format!("{path}: {error}"))?;
    let mut dir = full.parent();
    while let Some(folder) = dir {
        if folder == top || !folder.starts_with(top) || std::fs::remove_dir(folder).is_err() {
            break;
        }
        dir = folder.parent();
    }
    Ok(full)
}

/// Puts the working tree at `top` back to `target`: files that differ or are missing are
/// written, files git would see that `target` lacks are removed. Ignored files and submodules
/// are left alone. Returns the files written and removed.
pub(crate) fn restore(
    top: &Path,
    target: &Files,
    cache: &mut HashCache,
) -> Result<(Vec<String>, Vec<String>), String> {
    let current = working_files(top, cache)?;
    // Every file about to be written or removed is locked first, in sorted key order, and only
    // once none is held by a tool (a tool holding one makes this let everything go and wait).
    let keys: Vec<_> = current
        .iter()
        .filter(|(path, entry)| entry.mode != "160000" && !target.contains_key(*path))
        .map(|(path, _)| path)
        .chain(target.iter().filter_map(|(path, entry)| {
            (entry.mode != "160000" && current.get(path) != Some(entry)).then_some(path)
        }))
        .filter(|path| safe_relative(path))
        .filter_map(|path| file_locks::key_for(&top.join(path)).ok())
        .collect();
    let _locks = file_locks::lock_many_blocking(&keys);
    // Removals first, then writes; every file is tried and the errors are reported together.
    let (removed, mut errors) = shown_paths(
        current
            .iter()
            .filter(|&(path, entry)| entry.mode != "160000" && !target.contains_key(path))
            .map(|(path, _)| remove_file(top, path)),
    );
    let (restored, write_errors) = shown_paths(
        target
            .iter()
            .filter(|&(path, entry)| entry.mode != "160000" && current.get(path) != Some(entry))
            .map(|(path, entry)| write_file(top, path, entry)),
    );
    errors.extend(write_errors);
    if errors.is_empty() {
        Ok((restored, removed))
    } else {
        Err(format!(
            "some files could not be put back: {}",
            errors.join("; ")
        ))
    }
}

/// Splits the outcomes of file operations into the paths that were done (as shown) and the
/// errors of those that failed, each in order.
fn shown_paths(
    results: impl Iterator<Item = Result<PathBuf, String>>,
) -> (Vec<String>, Vec<String>) {
    results.fold(
        (Vec::new(), Vec::new()),
        |(mut done, mut errors), result| {
            match result {
                Ok(full) => done.push(full.display().to_string()),
                Err(error) => errors.push(error),
            }
            (done, errors)
        },
    )
}

/// A checkpoint's record, beside the session's journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    #[serde(flatten)]
    checkpoint: SessionCheckpoint,
    /// The journal's length in bytes when the turn started.
    #[serde(default)]
    journal_offset: u64,
    /// For `turn`: the files the turn changed, by repository root, so a review lists the
    /// session's changes and not edits made between turns.
    #[serde(default)]
    touched: BTreeMap<String, Vec<String>>,
}

/// The paths whose entries differ between `before` and `after`, submodules aside.
pub(crate) fn differing(before: &Files, after: &Files) -> Vec<String> {
    let paths: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    paths
        .into_iter()
        .filter(|path| {
            let (a, b) = (before.get(*path), after.get(*path));
            a != b
                && a.is_none_or(|entry| entry.mode != "160000")
                && b.is_none_or(|entry| entry.mode != "160000")
        })
        .cloned()
        .collect()
}

/// One repository's files when a turn started.
#[derive(Debug)]
struct Snapshot {
    top: PathBuf,
    files: Files,
    tree: String,
    parent: Option<String>,
}

/// What a turn started with, kept until it ends.
#[derive(Debug)]
struct Pending {
    prompt: String,
    at_unix_ms: u64,
    journal_offset: u64,
    messages: Option<Vec<u8>>,
    snapshots: Vec<Snapshot>,
    /// Folders of the session outside git, which nothing compares.
    unwatched: usize,
}

#[derive(Debug, Default)]
struct Inner {
    caches: HashMap<PathBuf, HashCache>,
    pending: Option<Pending>,
}

/// The conversation as a turn found it.
#[derive(Debug)]
struct Begun {
    at_unix_ms: u64,
    journal_offset: u64,
    messages: Option<Vec<u8>>,
}

/// One session's checkpoints: told about each root turn by the engine.
#[derive(Debug)]
pub(crate) struct SessionCheckpoints {
    session_id: String,
    /// `<data>/sessions/<id>.checkpoints`.
    dir: PathBuf,
    journal: PathBuf,
    folders: Vec<PathBuf>,
    inner: Mutex<Inner>,
    /// Where the session's conversation stood when the turn began, noted before the turn adds
    /// to it (the files are recorded beside the turn, later). Apart from `inner`, so beginning
    /// a turn on a runtime worker never waits for a merge or a slow checkpoint holding it.
    begun: Mutex<Option<Begun>>,
    /// Whether a root turn is running: from [`begin_turn`](imperium_engine::TurnCheckpoints::begin_turn)
    /// until `after_turn` is done. Kept apart from `inner`, which the checkpoint of the files
    /// holds for as long as reading the folders takes.
    turn_active: AtomicBool,
    /// Told about each checkpoint, to announce it (`session.checkpoint`).
    daemon: Weak<DaemonState>,
}

/// The folder a session's checkpoint records are kept in.
pub(crate) fn records_dir(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir
        .join("sessions")
        .join(format!("{session_id}.checkpoints"))
}

/// The ref keeping checkpoint `number`'s commit in the session's `index`th repository.
fn reference(session_id: &str, number: u32, index: usize) -> String {
    if index == 0 {
        format!("{REF_PREFIX}/{session_id}/{number}")
    } else {
        format!("{REF_PREFIX}/{session_id}/{number}-{index}")
    }
}

impl SessionCheckpoints {
    pub(crate) fn new(
        daemon: Weak<DaemonState>,
        data_dir: &Path,
        session_id: &str,
        journal: PathBuf,
        folders: Vec<PathBuf>,
    ) -> Self {
        SessionCheckpoints {
            session_id: session_id.to_string(),
            dir: records_dir(data_dir, session_id),
            journal,
            folders,
            inner: Mutex::default(),
            begun: Mutex::default(),
            turn_active: AtomicBool::new(false),
            daemon,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The working trees of the git repositories the session's folders are in.
    pub(crate) fn repositories(&self) -> Vec<PathBuf> {
        self.repositories_and_unwatched().0
    }

    /// The repositories, and how many of the session's folders are in none.
    fn repositories_and_unwatched(&self) -> (Vec<PathBuf>, usize) {
        self.folders.iter().fold(
            (Vec::<PathBuf>::new(), 0),
            |(mut tops, unwatched), folder| match safe_git::toplevel(folder) {
                Some(top) if !tops.contains(&top) => {
                    tops.push(top);
                    (tops, unwatched)
                }
                Some(_) => (tops, unwatched),
                None => (tops, unwatched + 1),
            },
        )
    }

    /// The files git would see in the working tree at `top`, with the session's hash cache.
    pub(crate) fn working_files(&self, top: &Path) -> Result<Files, String> {
        let mut inner = self.lock();
        working_files(top, inner.caches.entry(top.to_path_buf()).or_default())
    }

    /// Whether a root turn is running (between `begin_turn` and the end of `after_turn`). Never
    /// waits: the checkpoint of the files holds `inner` while it reads the folders, and a turn
    /// runs beside it.
    pub(crate) fn turn_running(&self) -> bool {
        self.turn_active.load(Ordering::SeqCst)
    }

    /// The session's checkpoints, oldest first.
    pub(crate) fn list(&self) -> Vec<SessionCheckpoint> {
        self.records()
            .into_iter()
            .map(|record| record.checkpoint)
            .collect()
    }

    fn records(&self) -> Vec<Record> {
        let mut records: Vec<Record> = std::fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.ends_with(".json") && !name.ends_with(".messages.json")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .filter_map(|text| serde_json::from_str(&text).ok())
            .collect();
        records.sort_by_key(|record| record.checkpoint.number);
        records
    }

    fn record(&self, number: u32) -> Option<Record> {
        let text = std::fs::read_to_string(self.dir.join(format!("{number}.json"))).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn next_number(&self) -> u32 {
        self.records()
            .last()
            .map_or(1, |record| record.checkpoint.number + 1)
    }

    fn snapshot(&self, inner: &mut Inner, top: &Path) -> Result<Snapshot, String> {
        let cache = inner.caches.entry(top.to_path_buf()).or_default();
        let files = working_files(top, cache)?;
        std::fs::create_dir_all(&self.dir).map_err(|error| error.to_string())?;
        let tree = write_tree(top, &files, &self.dir.join("index.tmp"))?;
        Ok(Snapshot {
            top: top.to_path_buf(),
            files,
            tree,
            parent: safe_git::head(top),
        })
    }

    /// Keeps `snapshots` as checkpoint commits on private refs, with a record.
    fn keep(
        &self,
        kind: &str,
        taken: Pending,
        touched: BTreeMap<String, Vec<String>>,
    ) -> Result<SessionCheckpoint, String> {
        let Pending {
            prompt,
            at_unix_ms,
            journal_offset,
            messages,
            snapshots,
            unwatched: _,
        } = taken;
        let number = self.next_number();
        let headline = prompt.lines().next().unwrap_or_default();
        let message = format!(
            "Imperium checkpoint {number} of session {}\n\n{headline}",
            self.session_id
        );
        let repos = snapshots
            .iter()
            .enumerate()
            .map(|(index, snapshot)| {
                let commit = commit_tree(
                    &snapshot.top,
                    &snapshot.tree,
                    snapshot.parent.as_deref(),
                    &message,
                )?;
                let name = reference(&self.session_id, number, index);
                run(command(&snapshot.top).args(["update-ref", &name, &commit]))?;
                Ok(CheckpointRepo {
                    root: snapshot.top.display().to_string(),
                    commit,
                    reference: name,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        std::fs::create_dir_all(&self.dir).map_err(|error| error.to_string())?;
        let conversation = kind == "turn";
        if let (true, Some(messages)) = (conversation, messages.as_deref()) {
            std::fs::write(self.dir.join(format!("{number}.messages.json")), messages)
                .map_err(|error| error.to_string())?;
        }
        let checkpoint = SessionCheckpoint {
            number,
            at_unix_ms,
            kind: kind.to_string(),
            prompt,
            repos,
            conversation,
        };
        let record = Record {
            checkpoint: checkpoint.clone(),
            journal_offset,
            touched,
        };
        let text = serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?;
        std::fs::write(self.dir.join(format!("{number}.json")), text)
            .map_err(|error| error.to_string())?;
        if let Some(daemon) = self.daemon.upgrade() {
            daemon.announce(
                SESSION_CHECKPOINT,
                SessionCheckpointParams {
                    session_id: self.session_id.clone(),
                    checkpoint: checkpoint.clone(),
                },
            );
        }
        Ok(checkpoint)
    }

    /// Records the files as they are now as a `rewind` checkpoint, with `prompt` saying what for.
    fn keep_now(
        &self,
        inner: &mut Inner,
        repos: &[PathBuf],
        prompt: &str,
    ) -> Result<SessionCheckpoint, String> {
        let snapshots = repos
            .iter()
            .map(|top| self.snapshot(inner, top))
            .collect::<Result<Vec<_>, _>>()?;
        let offset = imperium_engine::journal_len(&self.journal);
        let taken = Pending {
            prompt: prompt.to_string(),
            at_unix_ms: unix_ms(),
            journal_offset: offset,
            messages: None,
            snapshots,
            unwatched: 0,
        };
        self.keep("rewind", taken, BTreeMap::new())
    }

    /// Merges into the session's files while holding its checkpoint lock, so no turn records
    /// its files meanwhile (one that begins waits until the merge is written, then records the
    /// merged files). Refused while a turn is running. `check` runs first and writes nothing: an
    /// error, or `None` (nothing to write), ends the merge with no checkpoint taken. Once it
    /// passes, the files of `repos` are kept as a `merge` checkpoint (`prompt` says which branch
    /// is merged in), so rewinding the files to it undoes the merge, and `write` writes. When
    /// `write` fails, the files are put back from that checkpoint before the lock is let go.
    /// Every error is worded for the user: "nothing was merged: ..." when the files are as they
    /// were, or both errors and the checkpoint to rewind to when putting them back failed too.
    pub(crate) fn merge_files<C, W>(
        &self,
        repos: &[PathBuf],
        prompt: &str,
        check: impl FnOnce() -> Result<Option<C>, String>,
        write: impl FnOnce(C) -> Result<W, String>,
    ) -> Result<Option<(SessionCheckpoint, W)>, String> {
        let not_merged = |error: String| format!("nothing was merged: {error}");
        let mut inner = self.lock();
        if inner.pending.is_some() || self.turn_running() {
            return Err(not_merged(
                "a turn is running; wait for it to finish or stop it first".into(),
            ));
        }
        let Some(checked) = check().map_err(not_merged)? else {
            return Ok(None);
        };
        let snapshots = repos
            .iter()
            .map(|top| self.snapshot(&mut inner, top).map_err(not_merged))
            .collect::<Result<Vec<_>, _>>()?;
        let before: Vec<(PathBuf, Files)> = snapshots
            .iter()
            .map(|snapshot| (snapshot.top.clone(), snapshot.files.clone()))
            .collect();
        let taken = Pending {
            prompt: prompt.to_string(),
            at_unix_ms: unix_ms(),
            journal_offset: imperium_engine::journal_len(&self.journal),
            messages: None,
            snapshots,
            unwatched: 0,
        };
        let checkpoint = self
            .keep("merge", taken, BTreeMap::new())
            .map_err(not_merged)?;
        let error = match write(checked) {
            Ok(written) => return Ok(Some((checkpoint, written))),
            Err(error) => error,
        };
        // Put back what was written, with the lock still held, so nothing sees half a merge.
        let failed: Vec<String> = before
            .iter()
            .filter_map(|(top, files)| {
                let cache = inner.caches.entry(top.clone()).or_default();
                restore(top, files, cache)
                    .err()
                    .map(|restoring| format!("{}: {restoring}", top.display()))
            })
            .collect();
        if failed.is_empty() {
            Err(not_merged(format!(
                "{error}; the files were put back as they were"
            )))
        } else {
            Err(format!(
                "the merge was only partly written ({error}), and putting the files back failed \
                 too ({}); rewinding the files to checkpoint {} undoes whatever was written",
                failed.join("; "),
                checkpoint.number
            ))
        }
    }

    /// The files the session's turns changed from checkpoint `since` on, by repository root.
    pub(crate) fn touched_since(&self, since: u32) -> HashMap<String, BTreeSet<String>> {
        self.records()
            .into_iter()
            .filter(|record| record.checkpoint.number >= since)
            .flat_map(|record| record.touched)
            .fold(
                HashMap::<String, BTreeSet<String>>::new(),
                |mut touched, (root, paths)| {
                    touched.entry(root).or_default().extend(paths);
                    touched
                },
            )
    }

    /// The file `path` (relative, `/`-separated) of the repository at `top` as the session's last
    /// checkpoint that covers the repository held it: `None` when no checkpoint covers it,
    /// `Some(None)` when the checkpoint has no such file (it is new since).
    pub(crate) fn baseline_of(&self, top: &Path, path: &str) -> Option<Option<Vec<u8>>> {
        let record = self.records().into_iter().rev().find(|record| {
            record
                .checkpoint
                .repos
                .iter()
                .any(|repo| same_folder(&repo.root, top))
        })?;
        let repo = record
            .checkpoint
            .repos
            .iter()
            .find(|repo| same_folder(&repo.root, top))?;
        let files = commit_files(top, &repo.commit).ok()?;
        match files.get(path) {
            Some(entry) => Some(blob(top, &entry.sha).ok()),
            None => Some(None),
        }
    }

    /// Whether a turn of the session that has ended changed `path` of the repository at `top`.
    pub(crate) fn touched_in(&self, top: &Path, path: &str) -> bool {
        self.touched_since(0)
            .iter()
            .any(|(root, paths)| same_folder(root, top) && paths.contains(path))
    }

    /// Puts the files back to checkpoint `record`, first keeping them as they are as a `rewind`
    /// checkpoint. Returns that checkpoint and the files written and removed.
    fn rewind_files(&self, record: &Record) -> Result<(u32, Vec<String>, Vec<String>), String> {
        let mut inner = self.lock();
        if inner.pending.is_some() {
            return Err("a turn is running; wait for it to finish or stop it first".into());
        }
        self.rewind_locked(&mut inner, record)
    }

    /// [`rewind_files`](Self::rewind_files) for a caller that holds the lock and knows that no
    /// tool of a running turn writes meanwhile.
    fn rewind_locked(
        &self,
        inner: &mut Inner,
        record: &Record,
    ) -> Result<(u32, Vec<String>, Vec<String>), String> {
        let repos: Vec<PathBuf> = record
            .checkpoint
            .repos
            .iter()
            .map(|repo| PathBuf::from(&repo.root))
            .collect();
        // A session moved to another project keeps its older checkpoints, but it does not write
        // in the project it left.
        let here = self.repositories();
        if let Some(repo) = record
            .checkpoint
            .repos
            .iter()
            .find(|repo| !here.iter().any(|top| same_folder(&repo.root, top)))
        {
            return Err(format!(
                "this session no longer works in {}, so its files are not rewound; rewind the \
                 conversation only",
                repo.root
            ));
        }
        let undo = self.keep_now(inner, &repos, "")?;
        let mut restored = Vec::new();
        let mut removed = Vec::new();
        // Every repository is tried; a failure in one does not leave the rest unrewound.
        let mut errors = Vec::new();
        for repo in &record.checkpoint.repos {
            let top = PathBuf::from(&repo.root);
            let cache = inner.caches.entry(top.clone()).or_default();
            match commit_files(&top, &repo.commit).and_then(|target| restore(&top, &target, cache))
            {
                Ok((written, gone)) => {
                    restored.extend(written);
                    removed.extend(gone);
                }
                Err(error) => errors.push(format!("{}: {error}", repo.root)),
            }
        }
        if !errors.is_empty() {
            return Err(format!(
                "the files were only partly rewound ({}; {} restored, {} removed elsewhere: {}); \
                 rewinding the files to checkpoint {} undoes it",
                errors.join("; "),
                restored.len(),
                removed.len(),
                restored
                    .iter()
                    .chain(&removed)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                undo.number
            ));
        }
        Ok((undo.number, restored, removed))
    }
}

impl imperium_engine::TurnCheckpoints for SessionCheckpoints {
    fn begin_turn(&self) {
        self.turn_active.store(true, Ordering::SeqCst);
        let journal_offset = imperium_engine::journal_len(&self.journal);
        let messages = std::fs::read(imperium_engine::messages_path(&self.journal)).ok();
        *self.begun.lock().unwrap_or_else(PoisonError::into_inner) = Some(Begun {
            at_unix_ms: unix_ms(),
            journal_offset,
            messages,
        });
    }

    fn before_turn(&self, prompt: &str) {
        let mut inner = self.lock();
        let (tops, unwatched) = self.repositories_and_unwatched();
        let snapshots: Vec<Snapshot> = tops
            .into_iter()
            .filter_map(|top| match self.snapshot(&mut inner, &top) {
                Ok(snapshot) => Some(snapshot),
                Err(error) => {
                    tracing::warn!(session = %self.session_id, repo = %top.display(), %error, "could not checkpoint the repository");
                    None
                }
            })
            .collect();
        let begun = self
            .begun
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_else(|| Begun {
                at_unix_ms: unix_ms(),
                journal_offset: imperium_engine::journal_len(&self.journal),
                messages: std::fs::read(imperium_engine::messages_path(&self.journal)).ok(),
            });
        inner.pending = Some(Pending {
            prompt: prompt.to_string(),
            at_unix_ms: begun.at_unix_ms,
            journal_offset: begun.journal_offset,
            messages: begun.messages,
            snapshots,
            unwatched,
        });
    }

    fn changes(
        &self,
        limit: usize,
        deadline: std::time::Instant,
    ) -> Result<imperium_engine::ChangeScan, String> {
        // What the turn started with is copied under the lock, which is then let go: hashing
        // the folders holds nothing, so a turn that ends meanwhile still finds its record, and
        // a scan that fails or panics leaves it as it was.
        let (recorded, unwatched): (Vec<(PathBuf, Files, HashCache)>, usize) = {
            let mut inner = self.lock();
            let snapshots: Vec<(PathBuf, Files)> = match inner.pending.as_ref() {
                Some(pending) => pending
                    .snapshots
                    .iter()
                    .map(|snapshot| (snapshot.top.clone(), snapshot.files.clone()))
                    .collect(),
                None => {
                    return Err("no turn is recording its files: the session's folders are                                 outside git, or no turn is running"
                        .to_string());
                }
            };
            let unwatched = inner
                .pending
                .as_ref()
                .map_or(0, |pending| pending.unwatched);
            let recorded = snapshots
                .into_iter()
                .map(|(top, files)| {
                    let cache = inner.caches.entry(top.clone()).or_default().clone();
                    (top, files, cache)
                })
                .collect();
            (recorded, unwatched)
        };
        if recorded.is_empty() {
            return Err(
                "the session's folders are not in a git repository, so no change set is kept"
                    .to_string(),
            );
        }
        let mut scan = imperium_engine::ChangeScan {
            unwatched,
            ..Default::default()
        };
        // Each repository in turn; the first that cannot be compared ends the scan.
        for compared in recorded
            .into_iter()
            .map(|(top, before, cache)| changed_files(&top, &before, cache, limit, deadline))
        {
            let (truncated, changes) = compared?;
            scan.truncated |= truncated;
            scan.changes.extend(changes);
        }
        Ok(scan)
    }

    fn after_turn(&self) {
        /// Ends the turn however `after_turn` returns.
        struct Ended<'a>(&'a AtomicBool);
        impl Drop for Ended<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }
        let _ended = Ended(&self.turn_active);
        let mut inner = self.lock();
        let Some(pending) = inner.pending.take() else {
            return;
        };
        let touched: BTreeMap<String, Vec<String>> = pending
            .snapshots
            .iter()
            .filter_map(|snapshot| {
                let cache = inner.caches.entry(snapshot.top.clone()).or_default();
                match working_files(&snapshot.top, cache) {
                    Ok(files) => Some((
                        snapshot.top.display().to_string(),
                        differing(&snapshot.files, &files),
                    ))
                    .filter(|(_, changed)| !changed.is_empty()),
                    Err(error) => {
                        tracing::warn!(session = %self.session_id, %error, "could not list the repository's files after the turn");
                        None
                    }
                }
            })
            .collect();
        if touched.is_empty() {
            return;
        }
        if let Err(error) = self.keep("turn", pending, touched) {
            tracing::warn!(session = %self.session_id, %error, "could not record a checkpoint");
        }
    }

    fn checkpoint_now(&self, label: Option<&str>) -> Result<u32, CheckpointError> {
        let repos = self.repositories();
        if repos.is_empty() {
            return Err(CheckpointError::Unsupported(
                "none of the session's folders is in a git repository".into(),
            ));
        }
        let mut inner = self.lock();
        self.keep_now(&mut inner, &repos, label.unwrap_or("Harness checkpoint"))
            .map(|checkpoint| checkpoint.number)
            .map_err(CheckpointError::Failed)
    }

    fn rewind_now(&self, number: u32) -> Result<(), CheckpointError> {
        let record = self
            .record(number)
            .ok_or_else(|| CheckpointError::NotFound(format!("no checkpoint {number}")))?;
        // The turn waits for this call, so none of its own tools writes a file meanwhile; the
        // turn's record of what it started with stays, and is compared when it ends.
        let mut inner = self.lock();
        self.rewind_locked(&mut inner, &record)
            .map(|_| ())
            .map_err(CheckpointError::Failed)
    }

    fn branch(
        &self,
        at_turn: Option<usize>,
        title: Option<&str>,
    ) -> Result<imperium_engine::BranchedSession, CheckpointError> {
        let daemon = self
            .daemon
            .upgrade()
            .ok_or_else(|| CheckpointError::Unsupported("the daemon is stopping".into()))?;
        // The root turns that ended, by the event each ended with.
        let ends: Vec<usize> = imperium_engine::journal_events(&self.journal)
            .iter()
            .enumerate()
            .filter(|(_, event)| {
                event.agent_id == ROOT_AGENT
                    && matches!(
                        event.event,
                        SessionEvent::TurnCompleted { .. } | SessionEvent::TurnFailed { .. }
                    )
            })
            .map(|(index, _)| index)
            .collect();
        let end = match at_turn {
            Some(turn) => ends.get(turn),
            None => ends.last(),
        };
        let at = end
            .and_then(|end| u32::try_from(*end).ok())
            .ok_or_else(|| CheckpointError::NotFound("no such turn has ended".into()))?;
        let branched = daemon
            .branch(&imperium_protocol::methods::SessionBranchParams {
                session_id: self.session_id.clone(),
                at: Some(at),
                title: title.map(str::to_string),
                worktree: false,
                environment_id: None,
            })
            .map_err(CheckpointError::Failed)?;
        Ok(imperium_engine::BranchedSession {
            id: branched.session_id,
            title: title.map(str::to_string),
        })
    }
}

/// The files of the repository at `top` that differ from `before`, as the turn's changes, and
/// whether the scan stopped early (`limit` changes were passed).
fn changed_files(
    top: &Path,
    before: &Files,
    mut cache: HashCache,
    limit: usize,
    deadline: std::time::Instant,
) -> Result<(bool, Vec<imperium_engine::FileChange>), String> {
    let options = Scan {
        read_only: true,
        deadline: Some(deadline),
        before: Some(before),
        stop_after: limit,
    };
    let scanned = scan_files(top, &mut cache, &options)
        .map_err(|error| format!("the files could not be compared: {error}"))?;
    let mut paths: BTreeSet<&String> = scanned.files.keys().collect();
    if !scanned.truncated {
        paths.extend(before.keys());
    }
    let changes = paths
        .into_iter()
        .filter(|path| safe_relative(path))
        .filter_map(|path| {
            let (was, now) = (before.get(path), scanned.files.get(path));
            let unchanged = was == now
                || was.is_some_and(|entry| entry.mode == "160000")
                || now.is_some_and(|entry| entry.mode == "160000");
            (!unchanged).then(|| imperium_engine::FileChange {
                path: top.join(path),
                before: was.map(|entry| entry.sha.clone()),
                after: now
                    .map(|entry| entry.sha.clone())
                    .filter(|sha| !sha.is_empty()),
                large: scanned.large.contains(path),
            })
        })
        .collect();
    Ok((scanned.truncated, changes))
}

/// Deletes a session's checkpoints: their refs in each repository and their records.
pub(crate) fn forget(data_dir: &Path, session_id: &str) {
    // An imported session's packs.
    let _ = std::fs::remove_dir_all(crate::bundle::rewind::packs_dir(data_dir, session_id));
    let dir = records_dir(data_dir, session_id);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let recorded: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            std::fs::read_to_string(entry.path())
                .ok()
                .and_then(|text| serde_json::from_str::<Record>(&text).ok())
        })
        .flat_map(|record| record.checkpoint.repos)
        .collect();
    delete_imported_refs(data_dir, session_id, &recorded);
    let repos: BTreeSet<String> = recorded.into_iter().map(|repo| repo.root).collect();
    let prefix = format!("{REF_PREFIX}/{session_id}/");
    // The review's bases: `refs/imperium/review/<session>` and `<session>-<k>`.
    let review = format!("{}/{session_id}", crate::review::REF_PREFIX);
    for root in repos {
        let top = Path::new(&root);
        let Ok(out) = run(command(top).args([
            "for-each-ref",
            "--format=%(refname)",
            &prefix,
            crate::review::REF_PREFIX,
        ])) else {
            continue;
        };
        for name in String::from_utf8_lossy(&out).lines() {
            let reviewed = name == review || name.starts_with(&format!("{review}-"));
            if name.starts_with(&prefix) || reviewed {
                let _ = run(command(top).args(["update-ref", "-d", name]));
            }
        }
    }
    if let Err(error) = std::fs::remove_dir_all(&dir) {
        tracing::warn!(path = %dir.display(), %error, "could not delete the session's checkpoints");
    }
}

/// Deletes the refs a fork of an imported session took from its bundle, except one that another
/// fork of the same bundle still records.
fn delete_imported_refs(data_dir: &Path, session_id: &str, repos: &[CheckpointRepo]) {
    let imported = format!("{}/", crate::bundle::rewind::IMPORTED_PREFIX);
    let mut mine: BTreeSet<(&str, &str)> = repos
        .iter()
        .filter(|repo| repo.reference.starts_with(&imported))
        .map(|repo| (repo.root.as_str(), repo.reference.as_str()))
        .collect();
    if mine.is_empty() {
        return;
    }
    let own = records_dir(data_dir, session_id);
    for folder in std::fs::read_dir(data_dir.join("sessions"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| *path != own && path.extension().is_some_and(|e| e == "checkpoints"))
    {
        for record in std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .filter_map(|text| serde_json::from_str::<Record>(&text).ok())
        {
            mine.retain(|(root, reference)| {
                !record
                    .checkpoint
                    .repos
                    .iter()
                    .any(|repo| repo.root == **root && repo.reference == **reference)
            });
        }
    }
    for (root, reference) in mine {
        let _ = run(command(Path::new(root)).args(["update-ref", "-d", reference]));
    }
}

/// Records a checkpoint taken from an imported bundle in a fork. Its kind is `rewind`, so
/// [`commit_after`] does not take it for a turn's, and it has no conversation.
pub(crate) fn record_imported(
    data_dir: &Path,
    session_id: &str,
    number: u32,
    at_unix_ms: u64,
    repos: Vec<CheckpointRepo>,
    journal_offset: u64,
) -> Result<(), String> {
    let dir = records_dir(data_dir, session_id);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let path = dir.join(format!("{number}.json"));
    if path.exists() {
        return Err(format!("the fork already has a checkpoint {number}"));
    }
    let record = Record {
        checkpoint: SessionCheckpoint {
            number,
            at_unix_ms,
            kind: "rewind".to_string(),
            prompt: format!("imported checkpoint {number}"),
            repos,
            conversation: false,
        },
        journal_offset,
        touched: BTreeMap::new(),
    };
    let text = serde_json::to_string_pretty(&record).map_err(|error| error.to_string())?;
    std::fs::write(path, text).map_err(|error| error.to_string())
}

/// The files a session's repository at `repo` had at journal position `journal_bytes`, when a
/// later turn changed them: the "before" state of the first `turn` checkpoint taken at or after
/// that position (files unchanged by the turns in between are the same). `None` when no later
/// turn changed files, so the files as they are now are the ones.
pub(crate) fn commit_after(
    data_dir: &Path,
    session_id: &str,
    journal_bytes: u64,
    repo: &Path,
) -> Option<String> {
    let dir = records_dir(data_dir, session_id);
    let wanted = repo.canonicalize().ok()?;
    let mut records: Vec<Record> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.ends_with(".json") && !name.ends_with(".messages.json")
        })
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect();
    records.sort_by_key(|record| record.checkpoint.number);
    let record = records.into_iter().find(|record| {
        record.checkpoint.kind == "turn" && record.journal_offset >= journal_bytes
    })?;
    record
        .checkpoint
        .repos
        .into_iter()
        .find(|candidate| Path::new(&candidate.root).canonicalize().ok().as_ref() == Some(&wanted))
        .map(|candidate| candidate.commit)
}

/// The checkpoints session `session_id` has recorded on disk, oldest first, whether it is
/// running or not.
pub(crate) fn recorded(data_dir: &Path, session_id: &str) -> Vec<SessionCheckpoint> {
    let mut checkpoints: Vec<SessionCheckpoint> =
        std::fs::read_dir(records_dir(data_dir, session_id))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                name.ends_with(".json") && !name.ends_with(".messages.json")
            })
            .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
            .filter_map(|text| serde_json::from_str::<Record>(&text).ok())
            .map(|record| record.checkpoint)
            .collect();
    checkpoints.sort_by_key(|checkpoint| checkpoint.number);
    checkpoints
}

/// `session.checkpoints`.
pub(crate) fn list(
    state: &DaemonState,
    session_id: &str,
) -> Result<SessionCheckpointsResult, String> {
    if state.session(session_id).is_none() {
        return Err(format!("no running session {session_id}"));
    }
    let Some(checkpoints) = state.checkpoints_of(session_id) else {
        let reason = if state.settings().sessions.checkpoints {
            "the session's folders are not on this machine"
        } else {
            "checkpoints are turned off (sessions.checkpoints)"
        };
        return Ok(SessionCheckpointsResult {
            available: false,
            reason: Some(reason.into()),
            checkpoints: Vec::new(),
        });
    };
    let available = !checkpoints.repositories().is_empty();
    Ok(SessionCheckpointsResult {
        available,
        reason: (!available)
            .then(|| "none of the session's folders is in a git repository".to_string()),
        checkpoints: checkpoints.list(),
    })
}

/// How long a rewind waits for the turn it interrupted to end.
const END_TURN_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Interrupts the running turn and its subagents, as a cancel does (a tool waiting for approval
/// is cancelled with it), and waits for it to end. Runs on a blocking thread.
fn end_turn(
    state: &Arc<DaemonState>,
    id: &str,
    checkpoints: &SessionCheckpoints,
) -> Result<(), String> {
    let session = state
        .session(id)
        .ok_or_else(|| format!("no running session {id}"))?;
    let runtime =
        tokio::runtime::Handle::try_current().map_err(|_| "the daemon is stopping".to_string())?;
    runtime
        .block_on(session.cancel_turn(imperium_protocol::session::StopCause::User))
        .map_err(|_| "the session has ended".to_string())?;
    let started = std::time::Instant::now();
    while checkpoints.turn_running() {
        if started.elapsed() > END_TURN_WAIT {
            return Err("the turn did not stop in time; nothing was rewound".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

/// `session.rewind`: files first (so a failure leaves the conversation alone), then the
/// conversation, forked into a new session.
pub(crate) fn rewind(
    state: &Arc<DaemonState>,
    params: &SessionRewindParams,
) -> Result<SessionRewindResult, String> {
    let id = &params.session_id;
    if state.session(id).is_none() {
        return Err(format!("no running session {id}"));
    }
    let checkpoints = state
        .checkpoints_of(id)
        .ok_or("this session has no checkpoints")?;
    let record = checkpoints
        .record(params.checkpoint)
        .ok_or_else(|| format!("no checkpoint {}", params.checkpoint))?;
    let files = matches!(params.mode, RewindMode::Both | RewindMode::Files);
    let conversation = matches!(params.mode, RewindMode::Both | RewindMode::Conversation);
    if conversation && !record.checkpoint.conversation {
        return Err(format!(
            "checkpoint {} was taken by a rewind and has no conversation; rewind its files only",
            params.checkpoint
        ));
    }
    if conversation && let Some(why) = state.handover_rewind_refusal(id, record.journal_offset) {
        return Err(why.into());
    }
    // Only a rewind that can be done ends the turn, and no file is touched before it has ended.
    if checkpoints.turn_running() {
        end_turn(state, id, &checkpoints)?;
    }
    let mut result = SessionRewindResult::default();
    if files {
        let (undo, restored, removed) = checkpoints.rewind_files(&record)?;
        result.undo_checkpoint = Some(undo);
        result.restored = restored;
        result.removed = removed;
    }
    if conversation {
        let messages = std::fs::read(
            checkpoints
                .dir
                .join(format!("{}.messages.json", record.checkpoint.number)),
        )
        .ok();
        let forked = state.fork_session(id, record.journal_offset, messages)?;
        result.session_id = Some(forked);
        result.prompt = Some(record.checkpoint.prompt.clone());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use imperium_engine::TurnCheckpoints;

    /// Holds `inner` from another thread, as the checkpoint of a large folder does, until the
    /// returned sender is used.
    fn hold(
        checkpoints: &Arc<SessionCheckpoints>,
    ) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let held = Arc::clone(checkpoints);
        let thread = std::thread::spawn(move || {
            let _inner = held.lock();
            locked_tx.send(()).unwrap();
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();
        (release_tx, thread)
    }

    #[test]
    fn a_turn_is_running_from_its_start_whatever_the_slow_checkpoint_holds() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoints = Arc::new(SessionCheckpoints::new(
            Weak::new(),
            dir.path(),
            "s",
            dir.path().join("journal.jsonl"),
            Vec::new(),
        ));
        assert!(!checkpoints.turn_running());
        // A busy lock is not a turn.
        let (release, thread) = hold(&checkpoints);
        assert!(!checkpoints.turn_running(), "no turn has begun");
        release.send(()).unwrap();
        thread.join().unwrap();

        // The turn has begun, its files are not recorded yet, and the lock is busy.
        checkpoints.begin_turn();
        assert!(checkpoints.turn_running());
        let (release, thread) = hold(&checkpoints);
        assert!(checkpoints.turn_running(), "answered without the lock");
        release.send(()).unwrap();
        thread.join().unwrap();

        checkpoints.before_turn("hello");
        assert!(checkpoints.turn_running());
        checkpoints.after_turn();
        assert!(!checkpoints.turn_running(), "the turn is over");
    }

    /// What a harness asks for while its turn runs: a checkpoint of the files as they are, and a
    /// rewind to it that can itself be undone.
    #[test]
    fn a_harness_checkpoints_and_rewinds_during_its_turn() {
        let (_repo, repo) = changes_repo();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(&repo, data.path());
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        std::fs::write(repo.join("edit.txt"), "kept\n").unwrap();
        let number = checkpoints.checkpoint_now(Some("before the step")).unwrap();
        std::fs::write(repo.join("edit.txt"), "risky\n").unwrap();
        std::fs::write(repo.join("made.txt"), "new\n").unwrap();

        assert_eq!(
            checkpoints.rewind_now(number + 40),
            Err(CheckpointError::NotFound(format!(
                "no checkpoint {}",
                number + 40
            )))
        );
        checkpoints.rewind_now(number).unwrap();
        let read = |name: &str| std::fs::read_to_string(repo.join(name)).unwrap();
        assert_eq!(read("edit.txt"), "kept\n");
        assert!(!repo.join("made.txt").exists());

        // The files as they were just before the rewind are the checkpoint after it.
        checkpoints.rewind_now(number + 1).unwrap();
        assert_eq!(read("edit.txt"), "risky\n");
        assert_eq!(read("made.txt"), "new\n");
        checkpoints.after_turn();
        let kept = checkpoints.list();
        assert_eq!(kept[0].prompt, "before the step");
        assert_eq!(
            kept.last().unwrap().kind,
            "turn",
            "the turn is still recorded"
        );
    }

    #[test]
    fn a_session_outside_git_has_no_checkpoint_to_give() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(dir.path(), dir.path());
        assert!(matches!(
            checkpoints.checkpoint_now(None),
            Err(CheckpointError::Unsupported(_))
        ));
        assert!(!checkpoints.throwaway(), "a session's own folders");
    }

    #[test]
    fn a_turn_that_begins_during_a_merge_waits_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoints = Arc::new(SessionCheckpoints::new(
            Weak::new(),
            dir.path(),
            "s",
            dir.path().join("journal.jsonl"),
            Vec::new(),
        ));
        let (began_tx, began_rx) = std::sync::mpsc::channel();
        let (recorded_tx, recorded_rx) = std::sync::mpsc::channel();
        let mut turn = None;
        let merged = checkpoints
            .merge_files(
                &[],
                "Merge of branch b",
                || Ok(Some(())),
                |()| {
                    // A turn begins while the merge writes: it is running, and waits.
                    let starting = Arc::clone(&checkpoints);
                    turn = Some(std::thread::spawn(move || {
                        starting.begin_turn();
                        starting.before_turn("go");
                        recorded_tx.send(()).unwrap();
                    }));
                    for _ in 0..200 {
                        if checkpoints.turn_running() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    began_tx.send(checkpoints.turn_running()).unwrap();
                    assert!(
                        recorded_rx
                            .recv_timeout(Duration::from_millis(300))
                            .is_err(),
                        "the turn recorded its files during the merge"
                    );
                    Ok("written")
                },
            )
            .unwrap()
            .expect("checked");
        assert_eq!(merged.0.kind, "merge");
        assert_eq!(merged.1, "written");
        assert!(began_rx.recv().unwrap(), "the turn had begun");
        turn.unwrap().join().unwrap();
        recorded_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the turn goes on once the merge is written");
        // And a merge is refused while that turn runs.
        let refused = checkpoints
            .merge_files(&[], "again", || Ok(Some(())), |()| Ok(()))
            .unwrap_err();
        assert!(refused.contains("a turn is running"), "{refused}");
        checkpoints.after_turn();
    }

    #[test]
    fn a_merge_with_nothing_to_write_or_a_failed_check_takes_no_checkpoint() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoints = SessionCheckpoints::new(
            Weak::new(),
            dir.path(),
            "s",
            dir.path().join("journal.jsonl"),
            Vec::new(),
        );
        let nothing = checkpoints
            .merge_files(&[], "m", || Ok(None::<()>), |()| Ok(()))
            .unwrap();
        assert!(nothing.is_none());
        let refused = checkpoints
            .merge_files(
                &[],
                "m",
                || Err::<Option<()>, _>("moved".into()),
                |()| Ok(()),
            )
            .unwrap_err();
        assert_eq!(refused, "nothing was merged: moved");
        assert!(checkpoints.list().is_empty(), "no checkpoint was kept");
    }

    /// After a move to another project (`session.move`) a checkpoint of the old one is kept, and
    /// rewinding its files is refused: nothing is written there.
    #[test]
    fn a_checkpoint_of_a_folder_the_session_left_does_not_rewind_files() {
        let (_left, left) = changes_repo();
        let (_other, other) = changes_repo();
        let data = tempfile::tempdir().unwrap();
        let before = checkpoints_for(&left, data.path());
        let kept = before
            .keep_now(&mut before.lock(), &before.repositories(), "")
            .unwrap();
        std::fs::write(left.join("edit.txt"), "changed since\n").unwrap();

        let moved = checkpoints_for(&other, data.path());
        let record = moved.record(kept.number).expect("the checkpoint is kept");
        let refused = moved.rewind_files(&record).unwrap_err();
        assert!(refused.contains("no longer works in"), "{refused}");
        assert_eq!(
            std::fs::read_to_string(left.join("edit.txt")).unwrap(),
            "changed since\n"
        );
    }

    #[test]
    fn a_write_that_fails_partway_is_put_back_before_the_lock_is_let_go() {
        let (_guard, repo) = changes_repo();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(&repo, data.path());
        let before = std::fs::read_to_string(repo.join("edit.txt")).unwrap();
        let refused = checkpoints
            .merge_files(
                std::slice::from_ref(&repo),
                "Merge of branch b",
                || Ok(Some(())),
                |()| -> Result<(), String> {
                    // Half the merge is written, then a write fails.
                    std::fs::write(repo.join("edit.txt"), "merged\n").unwrap();
                    std::fs::write(repo.join("added.txt"), "merged\n").unwrap();
                    std::fs::remove_file(repo.join("gone.txt")).unwrap();
                    Err("deep/file.txt: the disk is full".into())
                },
            )
            .unwrap_err();
        assert!(
            refused.starts_with("nothing was merged: deep/file.txt: the disk is full"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("edit.txt")).unwrap(),
            before
        );
        assert!(!repo.join("added.txt").exists(), "the added file is gone");
        assert_eq!(
            std::fs::read_to_string(repo.join("gone.txt")).unwrap(),
            "bye\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join(".env")).unwrap(),
            "SECRET=1\n",
            "an ignored file is left alone"
        );
        // The lock was let go: a turn can record its files.
        checkpoints.begin_turn();
        checkpoints.before_turn("next");
        checkpoints.after_turn();
    }

    // ---- the turn's changes (`turn.changes`) ----

    fn run_git(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap()
            .status
            .success()
    }

    /// A repository with `keep.txt`, `edit.txt` and `gone.txt` committed, `.env` ignored.
    fn changes_repo() -> (tempfile::TempDir, PathBuf) {
        let guard = tempfile::tempdir().unwrap();
        let repo = safe_git::plain(&guard.path().canonicalize().unwrap());
        assert!(run_git(&repo, &["init", "-q"]));
        std::fs::write(repo.join("keep.txt"), "keep\n").unwrap();
        std::fs::write(repo.join("edit.txt"), "one\n").unwrap();
        std::fs::write(repo.join("gone.txt"), "bye\n").unwrap();
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        assert!(run_git(&repo, &["add", "."]));
        assert!(run_git(&repo, &["commit", "-q", "-m", "init"]));
        std::fs::write(repo.join(".env"), "SECRET=1\n").unwrap();
        (guard, repo)
    }

    fn checkpoints_for(repo: &Path, data: &Path) -> Arc<SessionCheckpoints> {
        Arc::new(SessionCheckpoints::new(
            Weak::new(),
            data,
            "s",
            data.join("journal.jsonl"),
            vec![repo.to_path_buf()],
        ))
    }

    fn soon() -> std::time::Instant {
        std::time::Instant::now() + std::time::Duration::from_secs(60)
    }

    #[test]
    fn the_turns_changes_are_added_modified_and_deleted_files_and_never_an_ignored_one() {
        let (_guard, repo) = changes_repo();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(&repo, data.path());
        // Before any turn is recorded there is nothing to compare with: that is an error, not
        // an empty change set.
        assert!(checkpoints.changes(100, soon()).is_err());
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        let none = checkpoints.changes(100, soon()).unwrap();
        assert!(none.changes.is_empty() && !none.truncated, "{none:?}");
        std::fs::write(repo.join("edit.txt"), "two\n").unwrap();
        std::fs::remove_file(repo.join("gone.txt")).unwrap();
        std::fs::write(repo.join("new.txt"), "new\n").unwrap();
        std::fs::write(repo.join(".env"), "SECRET=2\n").unwrap();
        let scan = checkpoints.changes(100, soon()).unwrap();
        let by_name: std::collections::BTreeMap<String, (bool, bool)> = scan
            .changes
            .iter()
            .map(|change| {
                (
                    change
                        .path
                        .strip_prefix(&repo)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    (change.before.is_some(), change.after.is_some()),
                )
            })
            .collect();
        assert_eq!(by_name.len(), 3, "{scan:?}");
        assert_eq!(by_name["edit.txt"], (true, true));
        assert_eq!(by_name["gone.txt"], (true, false), "a deletion is reported");
        assert_eq!(by_name["new.txt"], (false, true));
        assert!(!by_name.contains_key(".env"), "an ignored file is not seen");
        assert_eq!(scan.unwatched, 0);
        let edit = scan
            .changes
            .iter()
            .find(|c| c.path.ends_with("edit.txt"))
            .unwrap();
        assert_ne!(edit.before, edit.after);
        // Read only: the new content was not written to the object store.
        let added = scan
            .changes
            .iter()
            .find(|c| c.path.ends_with("new.txt"))
            .unwrap();
        assert!(!run_git(
            &repo,
            &["cat-file", "-e", added.after.as_ref().unwrap()]
        ));
        // Asking does not end or change the turn: it can be asked again, and the turn is kept.
        assert_eq!(checkpoints.changes(100, soon()).unwrap().changes.len(), 3);
        checkpoints.after_turn();
        assert_eq!(checkpoints.list().len(), 1, "the checkpoint is kept");
    }

    #[test]
    fn a_scan_running_while_the_turn_ends_does_not_cost_the_turn_its_checkpoint() {
        let (_guard, repo) = changes_repo();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(&repo, data.path());
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        std::fs::write(repo.join("edit.txt"), "two\n").unwrap();
        let scanning = Arc::clone(&checkpoints);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            let mut asked = 0;
            while !flag.load(Ordering::SeqCst) {
                let _ = scanning.changes(100, soon());
                asked += 1;
            }
            asked
        });
        checkpoints.after_turn();
        stop.store(true, Ordering::SeqCst);
        let asked = thread.join().unwrap();
        assert!(asked >= 1);
        assert_eq!(checkpoints.list().len(), 1, "the checkpoint was kept");
        // The turn is over: asking now says so.
        assert!(checkpoints.changes(100, soon()).is_err());
    }

    #[test]
    fn a_folder_outside_git_is_an_error_not_an_empty_change_set() {
        let folder = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(folder.path(), data.path());
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        let error = checkpoints.changes(100, soon()).unwrap_err();
        assert!(error.contains("not in a git repository"), "{error}");
    }

    #[test]
    fn a_folder_outside_git_beside_a_repository_is_counted_as_unwatched() {
        let (_guard, repo) = changes_repo();
        let other = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = Arc::new(SessionCheckpoints::new(
            Weak::new(),
            data.path(),
            "s",
            data.path().join("journal.jsonl"),
            vec![repo.clone(), other.path().to_path_buf()],
        ));
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        assert_eq!(checkpoints.changes(100, soon()).unwrap().unwatched, 1);
    }

    #[test]
    fn a_scan_past_its_deadline_fails_and_one_past_its_limit_stops_early() {
        let (_guard, repo) = changes_repo();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(&repo, data.path());
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        for n in 0..300 {
            std::fs::write(repo.join(format!("new{n}.txt")), format!("{n}\n")).unwrap();
        }
        let past = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now);
        let late = checkpoints.changes(1000, past).unwrap_err();
        assert!(late.contains("in time"), "{late}");
        std::fs::remove_file(repo.join("gone.txt")).unwrap();
        let scan = checkpoints.changes(10, soon()).unwrap();
        assert!(scan.truncated);
        assert!(scan.changes.len() > 10);
        assert!(
            !scan.changes.iter().any(|c| c.path.ends_with("gone.txt")),
            "a scan that stopped early does not look for deletions"
        );
        // The turn's record is as it was.
        let full = checkpoints.changes(1000, soon()).unwrap();
        assert!(!full.truncated);
        assert_eq!(full.changes.len(), 301);
    }

    #[test]
    fn a_new_file_too_large_to_hash_is_reported_as_large() {
        let (_guard, repo) = changes_repo();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(&repo, data.path());
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        let big = std::fs::File::create(repo.join("big.bin")).unwrap();
        big.set_len(LARGE_FILE + 1).unwrap();
        let scan = checkpoints.changes(100, soon()).unwrap();
        let big = scan
            .changes
            .iter()
            .find(|c| c.path.ends_with("big.bin"))
            .unwrap();
        assert!(big.large);
        assert_eq!(big.after, None);
        assert_eq!(big.before, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_tree_is_one_entry_and_its_target_is_not_read() {
        let (_guard, repo) = changes_repo();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "outside\n").unwrap();
        let data = tempfile::tempdir().unwrap();
        let checkpoints = checkpoints_for(&repo, data.path());
        checkpoints.begin_turn();
        checkpoints.before_turn("go");
        std::os::unix::fs::symlink(outside.path().join("secret.txt"), repo.join("link")).unwrap();
        let scan = checkpoints.changes(100, soon()).unwrap();
        assert_eq!(scan.changes.len(), 1, "{scan:?}");
        assert!(scan.changes[0].path.ends_with("link"));
        // The entry is the link's own text; changing the target changes nothing.
        let first = scan.changes[0].after.clone();
        std::fs::write(outside.path().join("secret.txt"), "changed\n").unwrap();
        assert_eq!(
            checkpoints.changes(100, soon()).unwrap().changes[0].after,
            first
        );
    }

    #[cfg(unix)]
    fn git(dir: &std::path::Path, args: &[&str]) -> (bool, String) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
        )
    }

    /// An index entry under a folder that is a link out of the working tree is not read.
    #[cfg(unix)]
    #[test]
    fn snapshots_do_not_follow_linked_folders_out_of_the_tree() {
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "private key\n").unwrap();
        let repo = tempfile::tempdir().unwrap();
        let top = repo.path().canonicalize().unwrap();
        git(&top, &["init", "-q"]);
        std::fs::write(top.join("a.txt"), "a\n").unwrap();
        git(&top, &["add", "a.txt"]);
        // `d/secret` in the index without touching the disk, then `d` made a link outside.
        let (_, empty) = git(&top, &["hash-object", "-w", "/dev/null"]);
        let entry = format!("100644,{empty},d/secret");
        git(&top, &["update-index", "--add", "--cacheinfo", &entry]);
        std::os::unix::fs::symlink(outside.path(), top.join("d")).unwrap();
        let files = working_files(&top, &mut HashCache::default()).unwrap();
        assert!(files.contains_key("a.txt"));
        assert!(
            !files.contains_key("d/secret"),
            "nothing is read through the link"
        );
        let secret = outside.path().join("secret").display().to_string();
        let (_, id) = git(&top, &["hash-object", &secret]);
        let (stored, _) = git(&top, &["cat-file", "-e", &id]);
        assert!(!stored, "the outside file was not stored");
    }

    #[test]
    fn nul_records_skip_empty_and_non_utf8_records() {
        let out = b"a\0\0b c\0\xff\xfe\0d";
        assert_eq!(nul_records(out).collect::<Vec<_>>(), ["a", "b c", "d"]);
    }

    #[test]
    fn file_outcomes_are_split_into_paths_and_errors_in_order() {
        let results = vec![
            Ok(PathBuf::from("one")),
            Err("first".to_string()),
            Ok(PathBuf::from("two")),
            Err("second".to_string()),
        ];
        let (done, errors) = shown_paths(results.into_iter());
        assert_eq!(done, ["one", "two"]);
        assert_eq!(errors, ["first", "second"]);
    }

    #[test]
    fn differing_lists_each_changed_path_once_and_skips_submodules() {
        let entry = |mode: &str, sha: &str| Entry {
            mode: mode.into(),
            sha: sha.into(),
        };
        let before = Files::from([
            ("same".to_string(), entry("100644", "1")),
            ("edited".to_string(), entry("100644", "1")),
            ("gone".to_string(), entry("100644", "1")),
            ("module".to_string(), entry("160000", "1")),
        ]);
        let after = Files::from([
            ("same".to_string(), entry("100644", "1")),
            ("edited".to_string(), entry("100644", "2")),
            ("new".to_string(), entry("100644", "3")),
            ("module".to_string(), entry("160000", "2")),
        ]);
        assert_eq!(differing(&before, &after), ["edited", "gone", "new"]);
    }
}
