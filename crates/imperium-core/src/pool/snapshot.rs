//! What a task takes with it to a paired computer: a filtered, scanned snapshot of the project,
//! made on the computer that sends the work.
//!
//! The filtering and both secret scans are [`crate::wire_snapshot`]'s; this module chooses what
//! it is given and remembers what each worker was sent. A git project leaves as a bundle with one
//! head under `refs/pool/`; any other folder is put into a throwaway repository, goes through the
//! same filters and leaves as a tar. Nothing here sends anything.
// Parts of the snapshot are only used by its tests.
#![allow(dead_code)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use imperium_protocol::methods::{PoolDispatchPreview, PoolLeftOut};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::pack_scan::{Known, Scratch};
use crate::safe_git::{command, run, text};
use crate::wire_snapshot::{self, Limits, Request, Source};

/// The largest bundle that is sent, and the most its files may hold together.
pub(crate) const BUNDLE_CAP: u64 = 512 << 20;
/// The same for a folder that is not a git repository.
pub(crate) const FOLDER_CAP: u64 = 200 << 20;
/// The wire commits' message. It leaves the computer, so it says nothing.
const MESSAGE: &str = "imperium pool snapshot";

/// What one worker knows one project as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mapping {
    /// Made up: it says nothing of the project's name or place.
    pub project_id: String,
    /// The wire commit sent last.
    #[serde(default)]
    pub commit: Option<String>,
    /// The user allowed this project to be sent to this worker.
    #[serde(default)]
    pub approved: bool,
}

/// What to snapshot, and for whom.
#[derive(Clone, Copy)]
pub(crate) struct Options<'a> {
    pub data: &'a Path,
    /// The worker's id among the paired computers.
    pub peer: &'a str,
    pub project: &'a Path,
    /// The task may change files: it starts from the last commit, without uncommitted work.
    pub writer: bool,
    /// Paths the user chose to send although left out for a reason that allows it.
    pub keep: &'a BTreeSet<String>,
    /// Whether the caller's own rules call a path secret.
    pub guarded: &'a dyn Fn(&str) -> bool,
    pub known: Known<'a>,
    /// The wire commit the worker said it holds.
    pub held: Option<&'a str>,
    /// The largest bundle or tar.
    pub cap: Option<u64>,
    /// Test switch: sends every file, so the final scan is what stands.
    #[cfg(test)]
    pub unfiltered: bool,
}

/// A snapshot written to disk, ready to send. Its file is removed when it is dropped.
#[derive(Debug)]
pub(crate) struct Prepared {
    pub project_id: String,
    /// The wire commit; `None` for a tar.
    pub commit: Option<String>,
    pub tar: bool,
    pub file: PathBuf,
    pub bytes: u64,
    pub sent: Vec<String>,
    pub left_out: Vec<PoolLeftOut>,
}

impl Prepared {
    /// What the user is shown before anything is sent. No secret is granted here.
    pub(crate) fn preview(&self, id: &str, worker: &str) -> PoolDispatchPreview {
        PoolDispatchPreview {
            id: id.to_string(),
            worker: worker.to_string(),
            sent: self.sent.clone(),
            left_out: self.left_out.clone(),
            bytes: self.bytes,
            grantable: Vec::new(),
        }
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

fn folder(data: &Path) -> PathBuf {
    data.join("pool").join("snapshots")
}

/// `name` when it can be one part of a path and of a ref.
fn component(name: &str) -> Result<&str, String> {
    if !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Ok(name)
    } else {
        Err("not a paired computer's id".to_string())
    }
}

fn mapping_file(data: &Path, peer: &str, project: &Path) -> Result<PathBuf, String> {
    let real = project
        .canonicalize()
        .map_err(|error| format!("the project folder: {error}"))?;
    let digest = Sha256::digest(real.as_os_str().as_encoded_bytes());
    let name = format!("{}.json", imperium_api::encoding::hex(&digest[..16]));
    Ok(folder(data).join(component(peer)?).join(name))
}

fn save(file: &Path, mapping: &Mapping) -> Result<(), String> {
    let body = serde_json::to_vec(mapping).map_err(|error| error.to_string())?;
    let parent = file.parent().ok_or("no folder for the snapshot record")?;
    std::fs::create_dir_all(parent).map_err(|error| format!("snapshot record: {error}"))?;
    std::fs::write(file, body).map_err(|error| format!("snapshot record: {error}"))
}

/// The record of `project` for the worker `peer`, made when there is none.
pub(crate) fn mapping(data: &Path, peer: &str, project: &Path) -> Result<Mapping, String> {
    let file = mapping_file(data, peer, project)?;
    if let Some(mapping) = std::fs::read(&file)
        .ok()
        .and_then(|body| serde_json::from_slice::<Mapping>(&body).ok())
        && component(&mapping.project_id).is_ok()
    {
        return Ok(mapping);
    }
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|_| "no random numbers".to_string())?;
    let mapping = Mapping {
        project_id: imperium_api::encoding::hex(&random),
        commit: None,
        approved: false,
    };
    save(&file, &mapping)?;
    Ok(mapping)
}

/// Records the user's yes to sending `project` to the worker `peer`.
pub(crate) fn record_approved(data: &Path, peer: &str, project: &Path) -> Result<(), String> {
    let mut record = mapping(data, peer, project)?;
    record.approved = true;
    save(&mapping_file(data, peer, project)?, &record)
}

/// Drops every record kept for the worker `peer`, approvals included. `pool` is the pool's folder.
pub(super) fn forget_peer(pool: &Path, peer: &str) -> Result<(), String> {
    match std::fs::remove_dir_all(pool.join("snapshots").join(component(peer)?)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("snapshot record: {error}"))
        }
        _ => Ok(()),
    }
}

/// Records that the worker `peer` now holds `commit` of `project`.
pub(crate) fn record_sent(
    data: &Path,
    peer: &str,
    project: &Path,
    commit: &str,
) -> Result<(), String> {
    let mut record = mapping(data, peer, project)?;
    record.commit = Some(commit.to_string());
    save(&mapping_file(data, peer, project)?, &record)
}

/// Whether `project` is the top of a git working tree (`true`) or in none (`false`).
fn is_repository(project: &Path) -> Result<bool, String> {
    let Ok(top) = run(command(project).args(["rev-parse", "--show-toplevel"])) else {
        if project
            .ancestors()
            .any(|folder| folder.join(".git").exists())
        {
            return Err("git could not read the project's repository".to_string());
        }
        return Ok(false);
    };
    let same = matches!(
        (Path::new(&text(&top)).canonicalize(), project.canonicalize()),
        (Ok(top), Ok(project)) if top == project
    );
    if same {
        Ok(true)
    } else {
        // The ignore rules above this folder would be lost if it were packed by itself.
        Err("the project is a folder inside a git repository: send the repository".to_string())
    }
}

/// Writes the snapshot of `options.project`. On an error no file is left.
pub(crate) fn prepare(options: &Options<'_>) -> Result<Prepared, String> {
    let record = mapping(options.data, options.peer, options.project)?;
    let out = folder(options.data).join("out");
    let scratch = folder(options.data).join("scratch");
    for dir in [&out, &scratch] {
        std::fs::create_dir_all(dir).map_err(|error| format!("snapshot folder: {error}"))?;
    }
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| "no random numbers".to_string())?;
    let name = imperium_api::encoding::hex(&random);
    if is_repository(options.project)? {
        let file = out.join(format!("{name}.bundle"));
        bundle(options, record, file, &scratch)
    } else {
        tar(options, record, out.join(format!("{name}.tar")), &scratch)
    }
}

fn left_out(list: &[wire_snapshot::LeftOut]) -> Vec<PoolLeftOut> {
    list.iter()
        .map(|left| PoolLeftOut {
            path: left.path.clone(),
            reason: left.reason.words().to_string(),
        })
        .collect()
}

fn bundle(
    options: &Options<'_>,
    record: Mapping,
    file: PathBuf,
    scratch: &Path,
) -> Result<Prepared, String> {
    let top = options.project;
    let peer = component(options.peer)?;
    let namespace = format!("refs/pool/{peer}/{}", record.project_id);
    // Only what was sent from here and the worker still holds is left out of the bundle.
    let previous = record
        .commit
        .as_deref()
        .filter(|commit| options.held == Some(*commit))
        .filter(|commit| {
            run(command(top).args(["cat-file", "-e", &format!("{commit}^{{commit}}")])).is_ok()
        });
    let cap = options.cap.unwrap_or(BUNDLE_CAP);
    let snapshot = wire_snapshot::take(&Request {
        top,
        scratch,
        bundle: &file,
        namespace: &namespace,
        message: MESSAGE,
        previous,
        source: if options.writer {
            Source::Head
        } else {
            Source::WorkingTree
        },
        keep: options.keep,
        guarded: options.guarded,
        known: options.known,
        limits: Limits {
            max_bytes: cap,
            ..Limits::default()
        },
        #[cfg(test)]
        unfiltered: options.unfiltered,
    })?;
    // Held so that git keeps the commit the next bundle is made on.
    let kept = format!("refs/imperium/pool/{peer}/{}/head", record.project_id);
    run(command(top).args(["update-ref", &kept, &snapshot.commit]))?;
    Ok(Prepared {
        project_id: record.project_id,
        commit: Some(snapshot.commit),
        tar: false,
        file,
        bytes: snapshot.bytes,
        sent: snapshot.sent,
        left_out: left_out(&snapshot.left_out),
    })
}

/// A folder that is no repository: the files its ignore rules allow are committed to a throwaway
/// one, snapshotted like any project, and the wire commit's files are written as a tar. A link
/// stays behind, since the worker takes none from a tar.
fn tar(
    options: &Options<'_>,
    record: Mapping,
    file: PathBuf,
    scratch: &Path,
) -> Result<Prepared, String> {
    let cap = options.cap.unwrap_or(FOLDER_CAP).min(FOLDER_CAP);
    let held = Scratch::new(scratch)?;
    let repo = held.path().join("repo");
    std::fs::create_dir_all(&repo).map_err(|error| format!("scratch folder: {error}"))?;
    run(command(&repo).args(["init", "--quiet"]))?;
    // Bytes leave as they are: no conversion, no filter, nothing dropped or expanded.
    let attributes = "* -export-ignore -export-subst -text -filter -ident -working-tree-encoding\n";
    std::fs::create_dir_all(repo.join(".git/info"))
        .and_then(|()| std::fs::write(repo.join(".git/info/attributes"), attributes))
        .map_err(|error| format!("scratch folder: {error}"))?;
    let source = options
        .project
        .canonicalize()
        .map_err(|error| format!("the project folder: {error}"))?;
    let source = crate::safe_git::plain(&source);
    let over_work_tree = || {
        let mut git = command(&repo);
        let mut git_dir = std::ffi::OsString::from("--git-dir=");
        git_dir.push(repo.join(".git"));
        let mut work_tree = std::ffi::OsString::from("--work-tree=");
        work_tree.push(&source);
        git.arg(git_dir).arg(work_tree);
        git
    };
    // Measured before anything is copied.
    let listed = run(over_work_tree().args(["ls-files", "-z", "--others", "--exclude-standard"]))?;
    let total: u64 = listed
        .split(|b| *b == 0)
        .filter_map(|path| std::str::from_utf8(path).ok())
        .filter_map(|path| std::fs::symlink_metadata(source.join(path)).ok())
        .filter(std::fs::Metadata::is_file)
        .map(|meta| meta.len())
        .sum();
    if total > cap {
        return Err(format!("the folder is over {} MiB", cap >> 20));
    }
    run(over_work_tree().args(["add", "-A"]))?;
    let tree = text(&run(command(&repo).args(["write-tree"]))?);
    let mut commit = command(&repo);
    commit.args(["commit-tree", "--no-gpg-sign", "-m", MESSAGE, &tree]);
    for who in ["AUTHOR", "COMMITTER"] {
        commit
            .env(format!("GIT_{who}_NAME"), "imperium")
            .env(format!("GIT_{who}_EMAIL"), "pool@imperium.invalid")
            .env(format!("GIT_{who}_DATE"), "@0 +0000");
    }
    let commit = text(&run(&mut commit)?);
    run(command(&repo).args(["update-ref", "HEAD", &commit]))?;

    let is_link = |path: &str| {
        std::fs::symlink_metadata(source.join(path)).is_ok_and(|meta| meta.is_symlink())
    };
    let guarded = |path: &str| is_link(path) || (options.guarded)(path);
    let snapshot = wire_snapshot::take(&Request {
        top: &repo,
        scratch,
        bundle: &held.path().join("folder.bundle"),
        namespace: "refs/pool/folder",
        message: MESSAGE,
        previous: None,
        source: Source::Head,
        keep: options.keep,
        guarded: &guarded,
        known: options.known,
        limits: Limits {
            max_bytes: cap,
            ..Limits::default()
        },
        #[cfg(test)]
        unfiltered: options.unfiltered,
    })?;
    let mut archive = command(&repo);
    archive.args(["archive", "--format=tar", "-o"]).arg(&file);
    archive.arg(&snapshot.commit);
    let written = run(&mut archive).and_then(|_| {
        let bytes = std::fs::metadata(&file)
            .map_err(|error| format!("the tar: {error}"))?
            .len();
        (bytes <= cap)
            .then_some(bytes)
            .ok_or_else(|| format!("the folder is over {} MiB", cap >> 20))
    });
    let bytes = written.inspect_err(|_| {
        let _ = std::fs::remove_file(&file);
    })?;
    let mut left = left_out(&snapshot.left_out);
    for entry in &mut left {
        if is_link(&entry.path) {
            entry.reason = "a link".to_string();
        }
    }
    Ok(Prepared {
        project_id: record.project_id,
        commit: None,
        tar: true,
        file,
        bytes,
        sent: snapshot.sent,
        left_out: left,
    })
}

#[cfg(test)]
mod tests;
