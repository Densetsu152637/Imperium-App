//! The worker's side of a snapshot: what each paired computer uploaded, kept apart under
//! `<data>/pool/cache/<peer>/`, and the checkout of it for a task. Also the sending side's two
//! requests.
//!
//! Everything here came from another computer. A bundle is checked in a repository of its own
//! before the cache takes it, a tar is read whole before a file of it is written, every name is
//! checked for all three systems, and git runs in pool mode ([`crate::safe_git::pool_command`]).
// The task runner that checks a snapshot out is a later piece of the pool.
#![allow(dead_code)]

use std::collections::HashSet;
use std::io::{Read as _, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use imperium_protocol::methods::{
    POOL_CHUNK_BYTES, PoolRequest, PoolSnapshotHave, PoolSnapshotPut,
};
use serde_json::{Value, json};

use super::requests::Requester;
use super::snapshot::{FOLDER_CAP, Prepared};
use crate::checkpoints;
use crate::pack_scan::is_object_id;
use crate::safe_git::{pool_command, run, text};

/// Raw bytes in one piece: its base64 and the rest of the request fit one chunk.
const PIECE: usize = (POOL_CHUNK_BYTES as usize - 4096) / 4 * 3;
/// The most commits one upload may bring, and one question may name.
const MAX_COMMITS: usize = 16;
/// What keeps a checkout from converting, filtering or expanding anything.
const AS_BYTES: &str = "* -text -eol -filter -ident -working-tree-encoding\n";

/// Held for every change to the cache, whichever channel asks.
static CHANGING: Mutex<()> = Mutex::new(());

/// The worker's caps, in bytes.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// One upload, and what it unpacks to.
    pub upload: u64,
    /// Everything kept for one paired computer.
    pub cache: u64,
}

pub(super) struct Cache {
    /// `<data>/pool`.
    pool: PathBuf,
    limits: Limits,
}

/// An id that can be one part of a path and of a ref.
fn id(name: &str) -> Result<&str, String> {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    if !name.is_empty() && name.len() <= 64 && name.bytes().all(plain) {
        Ok(name)
    } else {
        Err("not an id".to_string())
    }
}

/// A project's id. `incoming` is where uploads land, so no project may take that name.
fn project_id(name: &str) -> Result<&str, String> {
    let name = id(name)?;
    if name.eq_ignore_ascii_case("incoming") {
        return Err("not an id".to_string());
    }
    Ok(name)
}

fn object(commit: &str) -> Result<&str, String> {
    if is_object_id(commit) {
        Ok(commit)
    } else {
        Err("not a commit id".to_string())
    }
}

/// Whether `path` stays inside the folder it is written to, and out of git's, on all three
/// systems.
fn safe_path(path: &str) -> bool {
    checkpoints::safe_relative(path)
        && !path.starts_with('/')
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part.eq_ignore_ascii_case(".git")
                && !part.eq_ignore_ascii_case("git~1")
                && !part
                    .chars()
                    .any(|c| c.is_control() || c == '\\' || c == ':')
        })
}

fn io(error: std::io::Error) -> String {
    format!("the pool cache: {error}")
}

/// The bytes of every file under `dir`; links are not followed.
fn size_of(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => size_of(&entry.path()),
            Ok(meta) => meta.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Removes a folder, git's read-only files among them.
fn remove(dir: &Path) -> Result<(), String> {
    fn writable(dir: &Path) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                writable(&entry.path());
            } else if meta.is_file() {
                let mut permissions = meta.permissions();
                if permissions.readonly() {
                    #[allow(clippy::permissions_set_readonly_false)]
                    permissions.set_readonly(false);
                    let _ = std::fs::set_permissions(entry.path(), permissions);
                }
            }
        }
    }
    if std::fs::symlink_metadata(dir).is_err() {
        return Ok(());
    }
    #[cfg(windows)]
    writable(dir);
    std::fs::remove_dir_all(dir).map_err(io)
}

/// The files of a tar, checked whole: plain files and folders with safe names, and nothing else.
fn tar_files(tar: &[u8]) -> Result<Vec<(String, &[u8])>, String> {
    let bad = || "not a tar this computer takes".to_string();
    let field = |bytes: &[u8]| -> Result<String, String> {
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        std::str::from_utf8(&bytes[..end])
            .map(str::to_string)
            .map_err(|_| bad())
    };
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut long: Option<String> = None;
    let mut total = 0u64;
    let mut rest = tar;
    while rest.len() >= 512 {
        let (header, after) = rest.split_at(512);
        if header.iter().all(|b| *b == 0) {
            return Ok(files);
        }
        let size = field(&header[124..136])?;
        let size = usize::from_str_radix(size.trim(), 8).map_err(|_| bad())?;
        let body = after.get(..size).ok_or_else(bad)?;
        rest = after
            .get(size.checked_next_multiple_of(512).ok_or_else(bad)?..)
            .ok_or_else(bad)?;
        let kind = header[156];
        match kind {
            // The archive's comment.
            b'g' => continue,
            // A long name for the next entry: records of `<length> <key>=<value>\n`.
            b'x' => {
                let records = std::str::from_utf8(body).map_err(|_| bad())?;
                for record in records.lines() {
                    let (_, pair) = record.split_once(' ').ok_or_else(bad)?;
                    if let Some(path) = pair.strip_prefix("path=") {
                        long = Some(path.to_string());
                    } else if pair.starts_with("linkpath=") || pair.starts_with("size=") {
                        return Err(bad());
                    }
                }
                continue;
            }
            b'0' | 0 | b'5' => {}
            _ => return Err("the tar holds a link or a special file".to_string()),
        }
        let path = match long.take() {
            Some(path) => path,
            None => {
                let name = field(&header[..100])?;
                match field(&header[345..500])? {
                    prefix if prefix.is_empty() => name,
                    prefix => format!("{prefix}/{name}"),
                }
            }
        };
        let path = if kind == b'5' {
            path.strip_suffix('/').unwrap_or(&path).to_string()
        } else {
            path
        };
        if !safe_path(&path) {
            return Err("the tar holds a name that is not safe".to_string());
        }
        if kind == b'5' {
            continue;
        }
        if !seen.insert(path.to_lowercase()) {
            return Err("the tar names a file twice".to_string());
        }
        total = total.saturating_add(size as u64);
        if total > FOLDER_CAP {
            return Err("the folder is over the size limit".to_string());
        }
        files.push((path, body));
    }
    Err(bad())
}

/// Runs git with the given arguments and returns its output.
type Git<'a> = dyn Fn(&[&str]) -> Result<Vec<u8>, String> + 'a;

impl Cache {
    pub(super) fn new(data: &Path, limits: Limits) -> Self {
        Cache {
            pool: data.join("pool"),
            limits,
        }
    }

    /// Answers a snapshot request of the paired computer `peer`, whose cache is all it reaches.
    pub(super) fn answer(&self, peer: &str, request: PoolRequest) -> Result<Value, String> {
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let peer = id(peer)?;
        match request {
            PoolRequest::SnapshotHave(have) => self.have(peer, &have),
            PoolRequest::SnapshotPut(put) => self.put(peer, &put),
            PoolRequest::Forget(gone) => self.forget(peer, &gone.task_id),
            _ => Err("not a snapshot request".to_string()),
        }
    }

    fn peer(&self, peer: &str) -> PathBuf {
        self.pool.join("cache").join(peer)
    }

    /// The empty file git in pool mode reads in place of the user's configuration.
    fn empty(&self) -> Result<PathBuf, String> {
        let file = self.pool.join("empty-gitconfig");
        std::fs::create_dir_all(&self.pool).map_err(io)?;
        std::fs::write(&file, "").map_err(io)?;
        Ok(file)
    }

    fn holds(&self, repo: &Path, commit: &str) -> Result<bool, String> {
        if !repo.is_dir() {
            return Ok(false);
        }
        let name = format!("refs/pool/{}^{{commit}}", object(commit)?);
        let empty = self.empty()?;
        Ok(
            run(pool_command(repo, None, &empty).args(["rev-parse", "--verify", "-q", &name]))
                .is_ok(),
        )
    }

    fn have(&self, peer: &str, have: &PoolSnapshotHave) -> Result<Value, String> {
        let repo = self
            .peer(peer)
            .join(project_id(&have.project_id)?)
            .join("repo.git");
        let mut held = Vec::new();
        for commit in have.commits.iter().take(MAX_COMMITS) {
            if self.holds(&repo, commit)? {
                held.push(commit.clone());
            }
        }
        Ok(json!({"have": held}))
    }

    /// Takes one piece of an upload. Pieces come in order; a piece at 0 starts again. One
    /// upload of a computer is kept at a time.
    fn put(&self, peer: &str, put: &PoolSnapshotPut) -> Result<Value, String> {
        let project = project_id(&put.project_id)?;
        let commit = match (&put.commit, put.tar) {
            (Some(commit), false) => Some(object(commit)?),
            (None, true) => None,
            _ => return Err("an upload is a bundle with its commit, or a tar".to_string()),
        };
        let data = STANDARD
            .decode(&put.data)
            .map_err(|_| "a piece of the upload is not base64".to_string())?;
        let incoming = self.peer(peer).join("incoming");
        let part = incoming.join(format!("{project}.part"));
        let end = put.offset.saturating_add(data.len() as u64);
        let cap = self.limits.upload.min(if put.tar {
            // A tar is its files, their headers and padding.
            FOLDER_CAP.saturating_mul(2)
        } else {
            u64::MAX
        });
        if end > cap.min(self.limits.cache) {
            remove(&incoming)?;
            return Err("the upload is over what this computer takes".to_string());
        }
        if put.offset == 0 {
            remove(&incoming)?;
            std::fs::create_dir_all(&incoming).map_err(io)?;
        }
        let held = std::fs::metadata(&part).map_or(0, |meta| meta.len());
        if held != put.offset {
            return Err("a piece of the upload is out of order".to_string());
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part)
            .and_then(|mut file| file.write_all(&data))
            .map_err(io)?;
        if put.last {
            let installed = match commit {
                Some(commit) => self.take_bundle(peer, project, commit, &part),
                None => self.take_tar(peer, project, &part),
            };
            remove(&incoming)?;
            installed?;
            self.trim(peer, project)?;
        }
        Ok(json!({"received": end}))
    }

    /// Checks the bundle in a repository of its own that borrows the cache's objects, and only
    /// then adds it to the cache.
    fn take_bundle(
        &self,
        peer: &str,
        project: &str,
        commit: &str,
        bundle: &Path,
    ) -> Result<(), String> {
        let empty = self.empty()?;
        let folder = self.peer(peer).join(project);
        let repo = folder.join("repo.git");
        let quarantine = self.peer(peer).join("incoming").join("check.git");
        self.init(&quarantine, commit, repo.is_dir().then_some(&repo))?;
        let git = |args: &[&str]| run(pool_command(&quarantine, None, &empty).args(args));
        let heads = run(pool_command(&quarantine, None, &empty)
            .args(["bundle", "list-heads"])
            .arg(bundle))?;
        let heads = text(&heads);
        let one = heads.lines().count() == 1
            && heads
                .split_once(' ')
                .is_some_and(|(sha, name)| sha == commit && name.starts_with("refs/pool/"));
        if !one {
            return Err("the bundle has not the one head it was sent with".to_string());
        }
        // Git takes a bundle's prerequisites only when a ref reaches them.
        if repo.is_dir() {
            let held = run(pool_command(&repo, None, &empty).args([
                "for-each-ref",
                "--format=%(objectname)",
                "refs/pool/",
            ]))?;
            for held in text(&held).lines() {
                git(&["update-ref", &format!("refs/pool/{held}"), held])?;
            }
        }
        self.unbundle(&quarantine, bundle)?;
        self.check(&git, commit)?;
        if !repo.is_dir() {
            self.init(&repo, commit, None)?;
        }
        self.unbundle(&repo, bundle)?;
        let name = format!("refs/pool/{commit}");
        run(pool_command(&repo, None, &empty).args(["update-ref", &name, commit]))?;
        std::fs::write(folder.join("used"), "").map_err(io)
    }

    /// Adds the bundle's objects, checking each. No ref is written.
    fn unbundle(&self, repo: &Path, bundle: &Path) -> Result<(), String> {
        let empty = self.empty()?;
        let checked = [
            "-c",
            "transfer.fsckObjects=true",
            "-c",
            "fetch.fsckObjects=true",
        ];
        run(pool_command(repo, None, &empty)
            .args(checked)
            .args(["bundle", "unbundle"])
            .arg(bundle))
        .map(|_| ())
    }

    /// Refuses a commit whose files are not plain ones with safe names, within the caps.
    fn check(&self, git: &Git<'_>, commit: &str) -> Result<(), String> {
        // What the cache already holds was checked when it came.
        let listed = text(&git(&["rev-list", commit, "--not", "--all"])?);
        if listed.lines().count() > MAX_COMMITS {
            return Err("the snapshot has more history than a snapshot has".to_string());
        }
        for commit in listed.lines() {
            let tree = git(&["ls-tree", "-r", "-z", "-l", "--full-tree", commit])?;
            let mut total = 0u64;
            let mut seen = std::collections::HashSet::new();
            for record in tree.split(|b| *b == 0).filter(|r| !r.is_empty()) {
                let bad = || "the snapshot holds a name that is not safe".to_string();
                let record = std::str::from_utf8(record).map_err(|_| bad())?;
                let (meta, path) = record.split_once('\t').ok_or_else(bad)?;
                let mut meta = meta.split_ascii_whitespace();
                let mode = meta.next().unwrap_or_default();
                if !["100644", "100755", "120000"].contains(&mode) {
                    return Err("the snapshot holds something that is not a file".to_string());
                }
                if !safe_path(path) {
                    return Err(bad());
                }
                // Such a checkout would fail here; where names differ by case, it does not.
                if cfg!(any(windows, target_os = "macos")) && !seen.insert(path.to_lowercase()) {
                    return Err("the snapshot names two files that differ only in case".to_string());
                }
                total = total.saturating_add(meta.nth(2).and_then(|s| s.parse().ok()).unwrap_or(0));
            }
            if total > self.limits.cache {
                return Err("the snapshot unpacks to more than this computer takes".to_string());
            }
        }
        Ok(())
    }

    /// A bare repository of `commit`'s object format, borrowing the objects of `from`.
    fn init(&self, repo: &Path, commit: &str, from: Option<&PathBuf>) -> Result<(), String> {
        let format = if commit.len() == 64 { "sha256" } else { "sha1" };
        std::fs::create_dir_all(repo).map_err(io)?;
        let empty = self.empty()?;
        let mut git = pool_command(repo, None, &empty);
        git.args(["init", "--quiet", "--bare", "--template="])
            .arg(format!("--object-format={format}"));
        run(&mut git)?;
        if let Some(from) = from {
            alternates(repo, from)?;
        }
        Ok(())
    }

    fn take_tar(&self, peer: &str, project: &str, tar: &Path) -> Result<(), String> {
        let bytes = std::fs::read(tar).map_err(io)?;
        let files = tar_files(&bytes)?;
        let folder = self.peer(peer).join(project);
        let target = folder.join("files");
        remove(&target)?;
        std::fs::create_dir_all(&target).map_err(io)?;
        for (path, body) in files {
            write_new(&target.join(path), body)?;
        }
        std::fs::write(folder.join("used"), "").map_err(io)
    }

    /// The object folders that task folders read through.
    fn borrowed(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.pool.join("git"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|task| {
                std::fs::read_to_string(task.path().join("objects/info/alternates")).ok()
            })
            .flat_map(|lines| lines.lines().map(str::to_owned).collect::<Vec<_>>())
            .filter_map(|line| Path::new(&line).canonicalize().ok())
            .collect()
    }

    /// Evicts the computer's oldest projects until it is within its cap, never one a task still
    /// reads. The one just taken is removed too, with a refusal, when nothing else can go.
    fn trim(&self, peer: &str, newest: &str) -> Result<(), String> {
        let root = self.peer(peer);
        let borrowed = self.borrowed();
        let in_use = |project: &Path| {
            project
                .join("repo.git/objects")
                .canonicalize()
                .is_ok_and(|objects| borrowed.contains(&objects))
        };
        loop {
            if size_of(&root) <= self.limits.cache {
                return Ok(());
            }
            let oldest = std::fs::read_dir(&root)
                .map_err(io)?
                .flatten()
                .filter(|entry| {
                    entry.file_name() != newest && entry.path().is_dir() && !in_use(&entry.path())
                })
                .min_by_key(|entry| {
                    std::fs::metadata(entry.path().join("used"))
                        .and_then(|meta| meta.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH)
                });
            let Some(oldest) = oldest else {
                if !in_use(&root.join(newest)) {
                    remove(&root.join(newest))?;
                }
                return Err("the project is over this computer's cache".to_string());
            };
            remove(&oldest.path())?;
        }
    }

    /// Removes one task's folder, or, for no task, the computer's uploads and every task folder
    /// made from them.
    fn forget(&self, peer: &str, task: &str) -> Result<Value, String> {
        if !task.is_empty() {
            let folder = self.pool.join("git").join(id(task)?);
            if std::fs::read_to_string(folder.join("peer")).is_ok_and(|owner| owner == peer) {
                remove(&folder)?;
            }
            return Ok(json!({}));
        }
        for entry in std::fs::read_dir(self.pool.join("git"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if std::fs::read_to_string(entry.path().join("peer")).is_ok_and(|owner| owner == peer) {
                remove(&entry.path())?;
            }
        }
        remove(&self.peer(peer))?;
        Ok(json!({}))
    }

    /// Writes the snapshot's files into the empty folder `target` for the task `task`. A commit
    /// gets a git folder of its own at `<data>/pool/git/<task>`, returned, that only reads the
    /// cache's objects; a tar's files are copied.
    pub(super) fn checkout(
        &self,
        peer: &str,
        project: &str,
        commit: Option<&str>,
        task: &str,
        target: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
        let (peer, project, task) = (id(peer)?, project_id(project)?, id(task)?);
        if std::fs::read_dir(target).map_err(io)?.next().is_some() {
            return Err("the workspace is not empty".to_string());
        }
        let folder = self.peer(peer).join(project);
        // In use now, so it is not the next to be evicted.
        if folder.is_dir() {
            std::fs::write(folder.join("used"), "").map_err(io)?;
        }
        let Some(commit) = commit else {
            copy(&folder.join("files"), target)?;
            return Ok(None);
        };
        let repo = folder.join("repo.git");
        if !self.holds(&repo, commit)? {
            return Err("this computer does not hold that snapshot".to_string());
        }
        let git_dir = self.pool.join("git").join(task);
        if std::fs::symlink_metadata(&git_dir).is_ok() {
            return Err("the task already has a folder".to_string());
        }
        let made = self.fill(&git_dir, &repo, peer, commit, target);
        if made.is_err() {
            // Nothing else would remove it, and it keeps the project from being evicted.
            if let Err(error) = remove(&git_dir) {
                tracing::warn!(%error, "a failed checkout's git folder was left");
            }
        }
        made.map(|()| Some(git_dir))
    }

    /// Makes `git_dir` and writes the commit's files into `target`.
    fn fill(
        &self,
        git_dir: &Path,
        repo: &PathBuf,
        peer: &str,
        commit: &str,
        target: &Path,
    ) -> Result<(), String> {
        self.init(git_dir, commit, Some(repo))?;
        std::fs::create_dir_all(git_dir.join("info")).map_err(io)?;
        std::fs::write(git_dir.join("info/attributes"), AS_BYTES).map_err(io)?;
        std::fs::write(git_dir.join("peer"), peer).map_err(io)?;
        let empty = self.empty()?;
        run(pool_command(git_dir, None, &empty).args([
            "update-ref",
            "--no-deref",
            "HEAD",
            commit,
        ]))?;
        for args in [["read-tree", commit], ["checkout-index", "-a"]] {
            run(pool_command(git_dir, Some(target), &empty).args(args))?;
        }
        Ok(())
    }
}

/// Removes everything kept for a computer whose work is no longer taken: its uploads and every
/// task folder made from them. `pool` is the pool's folder.
pub(super) fn forget_computer(pool: &Path, peer: &str) -> Result<(), String> {
    let cache = Cache {
        pool: pool.to_path_buf(),
        limits: Limits {
            upload: 0,
            cache: 0,
        },
    };
    let _changing = CHANGING.lock().unwrap_or_else(PoisonError::into_inner);
    cache.forget(id(peer)?, "").map(drop)
}

/// Lets the repository at `repo` read the objects of the one at `from`.
fn alternates(repo: &Path, from: &Path) -> Result<(), String> {
    let objects = from.join("objects").canonicalize().map_err(io)?;
    let objects = crate::safe_git::plain(&objects);
    let line = format!("{}\n", objects.to_string_lossy().replace('\\', "/"));
    std::fs::create_dir_all(repo.join("objects/info"))
        .and_then(|()| std::fs::write(repo.join("objects/info/alternates"), line))
        .map_err(io)
}

/// Writes a file that must not exist yet.
fn write_new(file: &Path, body: &[u8]) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    std::fs::File::create_new(file)
        .and_then(|mut file| file.write_all(body))
        .map_err(io)
}

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    for entry in std::fs::read_dir(from).map_err(io)? {
        let entry = entry.map_err(io)?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type().map_err(io)?;
        if kind.is_dir() {
            std::fs::create_dir(&target).map_err(io)?;
            copy(&entry.path(), &target)?;
        } else if kind.is_file() {
            write_new(&target, &std::fs::read(entry.path()).map_err(io)?)?;
        }
    }
    Ok(())
}

/// Sends `request` and waits for its one reply.
async fn ask(requester: &Requester, request: &PoolRequest) -> Result<Value, String> {
    let mut pending = requester.send(request).await?;
    let reply = pending
        .next()
        .await
        .ok_or("the connection to the pool worker ended")?;
    pending.finished();
    match reply.get("error").and_then(Value::as_str) {
        Some(error) => Err(error.to_string()),
        None => Ok(reply),
    }
}

/// Which of `commits` the worker holds of this computer's project.
pub(super) async fn have(
    requester: &Requester,
    project_id: &str,
    commits: Vec<String>,
) -> Result<Vec<String>, String> {
    let request = PoolRequest::SnapshotHave(PoolSnapshotHave {
        project_id: project_id.to_string(),
        commits: commits.clone(),
    });
    let reply = ask(requester, &request).await?;
    let held = reply["have"].as_array().cloned().unwrap_or_default();
    // Only what was asked about.
    Ok(commits
        .into_iter()
        .filter(|commit| held.iter().any(|h| h.as_str() == Some(commit)))
        .collect())
}

/// Uploads a prepared snapshot, one piece at a time.
pub(super) async fn send(requester: &Requester, prepared: &Prepared) -> Result<(), String> {
    let mut file = std::fs::File::open(&prepared.file).map_err(io)?;
    let size = file.metadata().map_err(io)?.len();
    let mut offset = 0u64;
    loop {
        let mut piece = vec![0; PIECE.min(usize::try_from(size - offset).unwrap_or(PIECE))];
        file.seek(std::io::SeekFrom::Start(offset)).map_err(io)?;
        file.read_exact(&mut piece).map_err(io)?;
        let end = offset + piece.len() as u64;
        let request = PoolRequest::SnapshotPut(PoolSnapshotPut {
            project_id: prepared.project_id.clone(),
            commit: prepared.commit.clone(),
            tar: prepared.tar,
            offset,
            data: STANDARD.encode(&piece),
            last: end == size,
        });
        ask(requester, &request).await?;
        offset = end;
        if offset == size {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests;
