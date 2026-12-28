//! A project as it may leave this computer, and what comes back.
//!
//! [`take`] builds *wire commits* from a repository: HEAD's files, filtered and scanned, as a
//! commit with no history (or on top of the previous wire commit the caller names), and for
//! [`Source::WorkingTree`] a second commit on it holding the uncommitted and untracked files.
//! Author, committer and dates are fixed, so the same input gives the same commit ids, and no
//! commit of the repository's history is ever an ancestor of a wire commit. The commits are
//! written as a git bundle with one head, `<namespace>/head`, which is scanned again whole
//! ([`crate::pack_scan`]) before [`take`] returns.
//!
//! [`replay`] applies the commits another computer made on a wire commit to the real commit the
//! snapshot was taken from, as each commit's own changes, so the files left out keep their
//! contents. A returned bundle is untrusted: it is checked in a scratch repository first, and a
//! refused one writes nothing into the user's repository.
//!
//! Neither touches the user's index, work tree, HEAD or branches, and neither runs anything a
//! repository names ([`crate::safe_git`]). Both write only the private refs under the caller's
//! namespace.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use imperium_api::secrets;

use crate::checkpoints::{self, Entry, Files};
use crate::merge;
use crate::pack_scan::{self, Known, Scratch, certain_in, is_object_id};
use crate::safe_git::{command, run, text};

pub(crate) mod moved;
#[cfg(test)]
mod tests;

/// The author and committer of every wire commit.
const WIRE_EMAIL: &str = "wire@imperium.invalid";
const WIRE_NAME: &str = "imperium-wire";
/// Where a caller's namespace may be: never where the user's branches, tags or remotes are.
const NAMESPACES: [&str; 2] = ["refs/imperium/", "refs/pool/"];
/// Files whose change makes git itself behave differently.
const HELD: [&str; 3] = [".gitattributes", ".lfsconfig", ".gitmodules"];

/// The caps of one snapshot or one returned bundle.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Files in a snapshot; commits and changed files in a returned bundle.
    pub max_files: usize,
    /// One file. A larger one is left out of a snapshot and refused in a returned bundle.
    pub max_file_bytes: u64,
    /// All files of a snapshot together, and the bundle file.
    pub max_bytes: u64,
}

/// Most commits a returned bundle may hold.
const MAX_COMMITS: usize = 200;

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_files: 100_000,
            max_file_bytes: 16 << 20,
            max_bytes: 512 << 20,
        }
    }
}

/// What a snapshot holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The last commit's files: for a task that may change files.
    Head,
    /// Those, and a second commit with the uncommitted and untracked files.
    WorkingTree,
}

/// Why a file stays behind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// A file that usually holds secrets, or one the caller guards.
    Guarded,
    /// A certain credential or a known secret value is in it.
    Secret,
    /// The same, in its name.
    SecretName,
    /// Something in it looks like a secret. The user may send it.
    Heuristic,
    /// Not text, so only searched for certain secrets. The user may send it.
    Binary,
    /// A link whose target is outside the project.
    LinkOut,
    /// A name another computer could not check out safely.
    BadName,
    /// Another repository's commit.
    Submodule,
    /// Over [`Limits::max_file_bytes`].
    TooLarge,
}

impl Reason {
    /// Whether the user can have the file sent all the same.
    pub fn can_keep(self) -> bool {
        matches!(self, Reason::Heuristic | Reason::Binary)
    }

    /// The reason in words, for a preview.
    pub fn words(self) -> &'static str {
        match self {
            Reason::Guarded => "usually holds secrets",
            Reason::Secret => "holds a secret",
            Reason::SecretName => "its name holds a secret",
            Reason::Heuristic => "looks as if it holds a secret",
            Reason::Binary => "binary, so not scanned as text",
            Reason::LinkOut => "a link leading out of the project",
            Reason::BadName => "its name is not safe on every computer",
            Reason::Submodule => "a submodule",
            Reason::TooLarge => "too large",
        }
    }
}

/// A file that was not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftOut {
    pub path: String,
    pub reason: Reason,
}

/// What to take a snapshot of, and how.
pub struct Request<'a> {
    /// The top folder of the working tree.
    pub top: &'a Path,
    /// An absolute folder of the caller's for temporary files.
    pub scratch: &'a Path,
    /// Where the bundle is written.
    pub bundle: &'a Path,
    /// Under `refs/imperium/` or `refs/pool/`; the head is `<namespace>/head`.
    pub namespace: &'a str,
    /// The wire commits' message. It leaves the computer.
    pub message: &'a str,
    /// The wire commit of an earlier snapshot the receiver holds. The bundle then needs it.
    pub previous: Option<&'a str>,
    pub source: Source,
    /// Paths the user chose to send although left out for a reason that [`Reason::can_keep`].
    pub keep: &'a BTreeSet<String>,
    /// Whether the caller's own rules call a path secret.
    pub guarded: &'a dyn Fn(&str) -> bool,
    pub known: Known<'a>,
    pub limits: Limits,
    /// Test switch: sends every file, so the final scan is what stands.
    #[cfg(test)]
    pub(crate) unfiltered: bool,
}

/// A snapshot that was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The bundle's head.
    pub commit: String,
    /// The repository's commit the files are from.
    pub base: String,
    pub previous: Option<String>,
    pub sent: Vec<String>,
    /// [`replay`] refuses a change to any of these.
    pub left_out: Vec<LeftOut>,
    /// The bundle's size.
    pub bytes: u64,
}

/// Takes a snapshot and writes its bundle. On an error no bundle is left.
pub fn take(request: &Request<'_>) -> Result<Snapshot, String> {
    let top = request.top;
    let head_ref = namespaced(top, request.namespace, "head")?;
    if !request.bundle.is_absolute() {
        return Err("the bundle's path must be absolute".into());
    }
    if certain_in(request.message.as_bytes(), request.known).is_some() {
        return Err("the message holds a secret".into());
    }
    if let Some(previous) = request.previous {
        let wire = is_object_id(previous)
            && text(&run(command(top).args([
                "log",
                "-1",
                "--format=%ae",
                previous,
                "--",
            ]))?)
                == WIRE_EMAIL;
        if !wire {
            return Err("the previous commit is not a wire commit".into());
        }
    }
    let base = text(&run(command(top).args([
        "rev-parse",
        "--verify",
        "HEAD^{commit}",
    ]))?);
    let scratch = Scratch::new(request.scratch)?;
    let index = scratch.path().join("index");

    let (head, odd) = tree_files(top, &base)?;
    let working = match request.source {
        Source::Head => None,
        Source::WorkingTree => {
            let snapshot = merge::snapshot(top, &index)?;
            Some(merge::as_committed(top, &snapshot, &index)?.files)
        }
    };
    let mut left: HashMap<String, Reason> = odd
        .into_iter()
        .map(|path| (path, Reason::BadName))
        .collect();
    let mut judged = HashSet::new();
    let mut total = 0u64;
    for files in std::iter::once(&head).chain(working.as_ref()) {
        if files.len() > request.limits.max_files {
            return Err(format!(
                "the project has more than {} files",
                request.limits.max_files
            ));
        }
        filter(request, files, &mut judged, &mut left, &mut total)?;
    }
    #[cfg(test)]
    if request.unfiltered {
        left.clear();
    }

    let kept = |files: &Files| -> Files {
        files
            .iter()
            .filter(|(path, _)| !left.contains_key(*path))
            .map(|(path, entry)| (path.clone(), entry.clone()))
            .collect()
    };
    let first = kept(&head);
    let mut tree = checkpoints::write_tree(top, &first, &index)?;
    let mut commit = wire_commit(top, &tree, request.previous, request.message)?;
    let mut sent: BTreeSet<String> = first.keys().cloned().collect();
    if let Some(working) = &working {
        let second = kept(working);
        if second != first {
            tree = checkpoints::write_tree(top, &second, &index)?;
            commit = wire_commit(top, &tree, Some(&commit), request.message)?;
            sent.extend(second.keys().cloned());
        }
    }

    let before = run(command(top).args(["for-each-ref", "--format=%(objectname)", &head_ref]))?;
    let before = text(&before);
    run(command(top).args(["update-ref", &head_ref, &commit]))?;
    let written = write_bundle(request, &head_ref);
    if written.is_err() {
        let _ = std::fs::remove_file(request.bundle);
        let _ = if before.is_empty() {
            run(command(top).args(["update-ref", "-d", &head_ref]))
        } else {
            run(command(top).args(["update-ref", &head_ref, &before]))
        };
    }
    let bytes = written?;
    let mut left_out: Vec<LeftOut> = left
        .into_iter()
        .map(|(path, reason)| LeftOut { path, reason })
        .collect();
    left_out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Snapshot {
        commit,
        base,
        previous: request.previous.map(str::to_string),
        sent: sent.into_iter().collect(),
        left_out,
        bytes,
    })
}

/// Writes the bundle of `head_ref` and scans it whole. Returns its size.
fn write_bundle(request: &Request<'_>, head_ref: &str) -> Result<u64, String> {
    let mut git = command(request.top);
    git.args(["bundle", "create"])
        .arg(request.bundle)
        .arg(head_ref);
    if let Some(previous) = request.previous {
        git.arg(format!("^{previous}"));
    }
    run(&mut git)?;
    let bytes = std::fs::metadata(request.bundle)
        .map_err(|error| format!("the bundle: {error}"))?
        .len();
    if bytes > request.limits.max_bytes {
        return Err("the bundle is over the size limit".into());
    }
    pack_scan::scan_bundle(request.top, request.bundle, request.scratch, request.known)?;
    Ok(bytes)
}

/// Adds to `left` the files of `files` that stay behind. A path left out of one commit is left
/// out of both, so neither shows a change that is only the filter's.
fn filter(
    request: &Request<'_>,
    files: &Files,
    judged: &mut HashSet<(String, String, String)>,
    left: &mut HashMap<String, Reason>,
    total: &mut u64,
) -> Result<(), String> {
    let mut folded: HashSet<String> = HashSet::new();
    let mut read: Vec<(&String, &Entry)> = Vec::new();
    for (path, entry) in files {
        let reason = if bad_name(path) || !folded.insert(path.to_lowercase()) {
            Some(Reason::BadName)
        } else if entry.mode == "160000" {
            Some(Reason::Submodule)
        } else if usually_secret(path) || (request.guarded)(path) {
            Some(Reason::Guarded)
        } else if certain_in(path.as_bytes(), request.known).is_some() {
            Some(Reason::SecretName)
        } else {
            None
        };
        match reason {
            Some(reason) => {
                left.insert(path.clone(), reason);
            }
            None => {
                if judged.insert((path.clone(), entry.mode.clone(), entry.sha.clone())) {
                    read.push((path, entry));
                }
            }
        }
    }
    let sizes = sizes(
        request.top,
        read.iter().map(|(_, entry)| entry.sha.as_str()),
    )?;
    let mut wanted: Vec<(&String, &Entry)> = Vec::new();
    for ((path, entry), size) in read.into_iter().zip(sizes) {
        if size > request.limits.max_file_bytes {
            left.insert(path.clone(), Reason::TooLarge);
            continue;
        }
        *total = total.saturating_add(size);
        if *total > request.limits.max_bytes {
            return Err("the project's files are over the size limit".into());
        }
        wanted.push((path, entry));
    }
    let ids: Vec<String> = wanted.iter().map(|(_, entry)| entry.sha.clone()).collect();
    let mut at = 0;
    pack_scan::read_objects(request.top, &ids, |_, _, body| {
        let (path, entry) = wanted[at];
        at += 1;
        if let Some(reason) = judge(path, &entry.mode, body, request.known)
            && !(reason.can_keep() && request.keep.contains(path))
        {
            left.insert(path.clone(), reason);
        }
        Ok(())
    })
}

/// Why the contents of the file at `path` keep it behind.
fn judge(path: &str, mode: &str, body: &[u8], known: Known<'_>) -> Option<Reason> {
    if mode == "120000" && link_leads_out(path, body) {
        return Some(Reason::LinkOut);
    }
    if certain_in(body, known).is_some() {
        return Some(Reason::Secret);
    }
    let binary = body.iter().take(8192).any(|b| *b == 0);
    match std::str::from_utf8(body) {
        Ok(text) if !binary => secrets::any(text).map(|_| Reason::Heuristic),
        _ => Some(Reason::Binary),
    }
}

/// The sizes of the blobs `ids`, in order.
fn sizes<'a>(top: &Path, ids: impl Iterator<Item = &'a str>) -> Result<Vec<u64>, String> {
    let input: Vec<u8> = ids.flat_map(|id| format!("{id}\n").into_bytes()).collect();
    if input.is_empty() {
        return Ok(Vec::new());
    }
    let out = crate::safe_git::run_with_input(
        command(top).args(["cat-file", "--batch-check=%(objectsize)"]),
        input,
    )?;
    text(&out)
        .lines()
        .map(|line| {
            line.parse()
                .map_err(|_| "a file's contents are missing".to_string())
        })
        .collect()
}

/// The files of `commit`'s tree, and the names that are not UTF-8 (shown as near as they can be).
fn tree_files(top: &Path, commit: &str) -> Result<(Files, Vec<String>), String> {
    let out = run(command(top).args(["ls-tree", "-r", "-z", "--full-tree", commit]))?;
    let (mut files, mut odd) = (Files::new(), Vec::new());
    for record in out.split(|b| *b == 0).filter(|record| !record.is_empty()) {
        let Ok(record) = std::str::from_utf8(record) else {
            let lossy = String::from_utf8_lossy(record);
            odd.push(lossy.split_once('\t').map_or("?", |(_, p)| p).to_string());
            continue;
        };
        let parsed = record.split_once('\t').and_then(|(meta, path)| {
            let parts: Vec<&str> = meta.split(' ').collect();
            let [mode, _kind, sha] = parts[..] else {
                return None;
            };
            Some((path, mode, sha))
        });
        let (path, mode, sha) = parsed.ok_or("git listed a tree it cannot be read from")?;
        files.insert(
            path.to_string(),
            Entry {
                mode: mode.to_string(),
                sha: sha.to_string(),
            },
        );
    }
    Ok((files, odd))
}

/// `<namespace>/<name>`, when the namespace is one this module may write.
fn namespaced(top: &Path, namespace: &str, name: &str) -> Result<String, String> {
    let full = format!("{namespace}/{name}");
    if !NAMESPACES.iter().any(|allowed| full.starts_with(allowed)) {
        return Err("the ref namespace must be under refs/imperium/ or refs/pool/".into());
    }
    run(command(top).args(["check-ref-format", &full]))
        .map_err(|_| "not a ref namespace".to_string())?;
    Ok(full)
}

fn wire_commit(
    top: &Path,
    tree: &str,
    parent: Option<&str>,
    message: &str,
) -> Result<String, String> {
    let mut git = command(top);
    git.args(["-c", "i18n.commitEncoding=utf-8"]).args([
        "commit-tree",
        "--no-gpg-sign",
        "-m",
        message,
    ]);
    if let Some(parent) = parent {
        git.args(["-p", parent]);
    }
    git.arg(tree);
    for who in ["AUTHOR", "COMMITTER"] {
        git.env(format!("GIT_{who}_NAME"), WIRE_NAME)
            .env(format!("GIT_{who}_EMAIL"), WIRE_EMAIL)
            .env(format!("GIT_{who}_DATE"), "@0 +0000");
    }
    run(&mut git).map(|out| text(&out))
}

/// Files that hold secrets by their name, whatever is in them.
fn usually_secret(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let example = [".example", ".sample", ".template"]
        .iter()
        .any(|end| name.ends_with(end));
    let env = name == ".env" || name.starts_with(".env.") || name.ends_with(".env");
    (env && !example)
        || [".pem", ".key", ".pfx", ".p12", ".jks", ".keystore", ".kdbx"]
            .iter()
            .any(|end| name.ends_with(end))
        || [
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed25519",
            ".netrc",
            "_netrc",
            ".npmrc",
            ".pypirc",
            ".git-credentials",
            "credentials.json",
            "secrets.json",
        ]
        .contains(&name.as_str())
}

/// Whether checking `path` out on any of the three systems could write somewhere else, or into
/// git's own folder.
fn bad_name(path: &str) -> bool {
    !checkpoints::safe_relative(path)
        || path.split('/').any(|part| {
            part.is_empty()
                || part.ends_with(['.', ' '])
                || part.eq_ignore_ascii_case("git~1")
                || part
                    .chars()
                    .any(|c| c.is_control() || c == '\\' || c == ':')
        })
}

/// Whether the link at `path` with target `target` could lead out of the project. A `..` after a
/// name is refused too: the name may itself be a link.
fn link_leads_out(path: &str, target: &[u8]) -> bool {
    let Ok(target) = std::str::from_utf8(target) else {
        return true;
    };
    if target.is_empty() || target.starts_with('/') || target.contains(['\\', ':', '\0']) {
        return true;
    }
    let mut depth = path.matches('/').count();
    let mut named = false;
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." if named || depth == 0 => return true,
            ".." => depth -= 1,
            part if part.eq_ignore_ascii_case(".git") => return true,
            _ => named = true,
        }
    }
    false
}

/// What to replay, and onto what.
pub struct ReplayRequest<'a> {
    pub top: &'a Path,
    /// An absolute folder of the caller's for temporary files.
    pub scratch: &'a Path,
    /// The returned bundle. Untrusted.
    pub bundle: &'a Path,
    /// Under `refs/imperium/` or `refs/pool/`; the result is kept at `<namespace>/result`.
    pub namespace: &'a str,
    /// The wire commit the other computer started from.
    pub wire: &'a str,
    /// The repository's commit that snapshot was taken from ([`Snapshot::base`]).
    pub base: &'a str,
    /// The paths that were not sent.
    pub left_out: &'a BTreeSet<String>,
    /// The user accepted the changes [`Replayed::Held`] named.
    pub accept_held: bool,
    pub limits: Limits,
}

/// What a replay gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replayed {
    /// The new commits on the base, oldest first. No branch points at them.
    Done(Vec<String>),
    /// Files that change how git behaves would change: nothing was written.
    Held(Vec<String>),
}

struct Change {
    path: String,
    old: Option<Entry>,
    new: Option<Entry>,
}

/// Applies each returned commit's own changes to `base`, in order. Refuses the whole bundle, with
/// nothing written, when any commit is a merge, changes a path that was not sent, has a name or a
/// link that is not safe, or changes a file that differs from what was sent.
pub fn replay(request: &ReplayRequest<'_>) -> Result<Replayed, String> {
    let ReplayRequest {
        top,
        wire,
        base,
        limits,
        ..
    } = *request;
    let result_ref = namespaced(top, request.namespace, "result")?;
    if !request.bundle.is_absolute() {
        return Err("the bundle's path must be absolute".into());
    }
    if !is_object_id(wire) || !is_object_id(base) {
        return Err("not a commit id".into());
    }
    let size = std::fs::metadata(request.bundle)
        .map_err(|error| format!("the bundle: {error}"))?
        .len();
    if size > limits.max_bytes {
        return Err("the returned bundle is over the size limit".into());
    }
    let header = pack_scan::header(request.bundle)?;
    let [(tip, _)] = header.heads.as_slice() else {
        return Err("the returned bundle must have one head".into());
    };
    if header.prerequisites.iter().any(|id| id != wire) {
        return Err("the returned bundle builds on something that was not sent".into());
    }
    let scratch = Scratch::new(request.scratch)?;
    let repo = pack_scan::unbundled(top, request.bundle, &scratch)?;
    let listed = text(&run(command(&repo).args([
        "rev-list",
        "--parents",
        "--topo-order",
        "--reverse",
        tip,
        &format!("^{wire}"),
    ]))?);
    let lines: Vec<&str> = listed.lines().collect();
    // Each commit costs processes and a tree of its own; a worker makes one a command at most.
    if lines.len() > limits.max_files.min(MAX_COMMITS) {
        return Err("the returned bundle has too many commits".into());
    }

    let (mut files, odd) = tree_files(top, base)?;
    if !odd.is_empty() {
        return Err("the project has file names that cannot be replayed onto".into());
    }
    let left: Vec<String> = request.left_out.iter().map(|p| p.to_lowercase()).collect();
    let mut folded = Folded::default();
    files.keys().for_each(|path| folded.count(path, true));
    let mut previous = wire.to_string();
    let mut steps: Vec<(Files, String)> = Vec::new();
    let mut held = BTreeSet::new();
    let mut count = 0;
    for line in lines {
        let mut ids = line.split(' ');
        let (Some(commit), Some(parent), None) = (ids.next(), ids.next(), ids.next()) else {
            return Err("a returned commit is a merge or has no parent".into());
        };
        if parent != previous {
            return Err("the returned commits are not one line from what was sent".into());
        }
        let changes = changes(&repo, parent, commit)?;
        count += changes.len();
        if count > limits.max_files {
            return Err("the returned commits change too many files".into());
        }
        // One process for the sizes of the whole commit.
        let shas = changes.iter().filter_map(|c| c.new.as_ref());
        let mut sized = sizes(&repo, shas.map(|new| new.sha.as_str()))?.into_iter();
        for change in &changes {
            let size = change.new.as_ref().and_then(|_| sized.next());
            check(&repo, change, size, &left, &files, limits)?;
            let name = change.path.rsplit('/').next().unwrap_or_default();
            if HELD.iter().any(|held| name.eq_ignore_ascii_case(held)) {
                held.insert(change.path.clone());
            }
        }
        // Removals first, so a file can become a folder.
        for change in changes.iter().filter(|c| c.new.is_none()) {
            if files.remove(&change.path).is_some() {
                folded.count(&change.path, false);
            }
        }
        for change in &changes {
            if let Some(new) = &change.new {
                if folded.taken(&change.path, files.contains_key(&change.path)) {
                    return Err(format!("{}: another file is in its place", change.path));
                }
                if files.insert(change.path.clone(), new.clone()).is_none() {
                    folded.count(&change.path, true);
                }
            }
        }
        let message = run(command(&repo).args(["log", "-1", "--format=%B", commit, "--"]))?;
        let message: String = text(&message)
            .chars()
            .filter(|c| *c != '\0')
            .take(4000)
            .collect();
        steps.push((files.clone(), message));
        previous = commit.to_string();
    }
    if previous != *tip {
        return Err("the returned head does not build on what was sent".into());
    }
    if !held.is_empty() && !request.accept_held {
        return Ok(Replayed::Held(held.into_iter().collect()));
    }

    pack_scan::unbundle(top, request.bundle)?;
    let index = scratch.path().join("index");
    let mut parent = base.to_string();
    let mut made = Vec::new();
    for (files, message) in steps {
        let tree = checkpoints::write_tree(top, &files, &index)?;
        let message = if message.is_empty() {
            "Imperium replayed commit"
        } else {
            &message
        };
        // A fixed date: repeating a replay gives the same ids.
        parent = moved::fixed_commit(top, &tree, Some(&parent), message)?;
        made.push(parent.clone());
    }
    run(command(top).args(["update-ref", &result_ref, &parent]))?;
    Ok(Replayed::Done(made))
}

/// What `commit` changes from `parent`.
fn changes(repo: &Path, parent: &str, commit: &str) -> Result<Vec<Change>, String> {
    let out = run(command(repo).args([
        "diff-tree",
        "-r",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--no-commit-id",
        parent,
        commit,
    ]))?;
    let bad = || "a returned commit cannot be read".to_string();
    let mut records = out.split(|b| *b == 0).filter(|record| !record.is_empty());
    let mut changes = Vec::new();
    while let Some(meta) = records.next() {
        let meta = std::str::from_utf8(meta).map_err(|_| bad())?;
        let parts: Vec<&str> = meta.strip_prefix(':').ok_or_else(bad)?.split(' ').collect();
        let [old_mode, new_mode, old_sha, new_sha, _] = parts[..] else {
            return Err(bad());
        };
        let path = records.next().ok_or_else(bad)?;
        let path = std::str::from_utf8(path)
            .map_err(|_| "a returned file name is not UTF-8".to_string())?;
        let entry = |mode: &str, sha: &str| {
            (mode != "000000").then(|| Entry {
                mode: mode.to_string(),
                sha: sha.to_string(),
            })
        };
        changes.push(Change {
            path: path.to_string(),
            old: entry(old_mode, old_sha),
            new: entry(new_mode, new_sha),
        });
    }
    Ok(changes)
}

/// The files of a tree and the folders they are in, without regard to case: how many of the
/// files have each, so that looking a path up does not scan them all.
#[derive(Default)]
struct Folded {
    files: std::collections::HashMap<String, usize>,
    folders: std::collections::HashMap<String, usize>,
}

impl Folded {
    fn count(&mut self, path: &str, add: bool) {
        let path = path.to_lowercase();
        let step = |map: &mut std::collections::HashMap<String, usize>, key: &str| {
            let held = map.entry(key.to_string()).or_default();
            *held = if add {
                *held + 1
            } else {
                held.saturating_sub(1)
            };
        };
        for (at, _) in path.match_indices('/') {
            step(&mut self.folders, &path[..at]);
        }
        step(&mut self.files, &path);
    }

    /// Whether a file other than `path` itself (`held`: the tree has it) is where it would go:
    /// its case twin, a file in a folder of its name, or a file where one of its folders is.
    fn taken(&self, path: &str, held: bool) -> bool {
        let path = path.to_lowercase();
        let has = |map: &std::collections::HashMap<String, usize>, key: &str| {
            map.get(key).copied().unwrap_or_default()
        };
        has(&self.files, &path) > usize::from(held)
            || has(&self.folders, &path) > 0
            || path
                .match_indices('/')
                .any(|(at, _)| has(&self.files, &path[..at]) > 0)
    }
}

/// Whether two paths are one, or one is a folder the other is in.
fn overlaps(a: &str, b: &str) -> bool {
    let inside = |a: &str, b: &str| {
        a.strip_prefix(b)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    inside(a, b) || inside(b, a)
}

fn check(
    repo: &Path,
    change: &Change,
    size: Option<u64>,
    left: &[String],
    files: &Files,
    limits: Limits,
) -> Result<(), String> {
    let path = &change.path;
    if bad_name(path) {
        return Err("a returned file name is not safe".into());
    }
    let folded = path.to_lowercase();
    if left.iter().any(|left| overlaps(left, &folded)) {
        return Err(format!("{path}: it was not sent, so it cannot be changed"));
    }
    if files.get(path) != change.old.as_ref() {
        return Err(format!("{path}: it differs from what was sent"));
    }
    let Some(new) = &change.new else {
        return Ok(());
    };
    if !["100644", "100755", "120000"].contains(&new.mode.as_str()) {
        return Err(format!("{path}: only files and links can be returned"));
    }
    if size.is_none_or(|size| size > limits.max_file_bytes) {
        return Err(format!("{path}: it is over the size limit"));
    }
    if new.mode == "120000" && link_leads_out(path, &checkpoints::blob(repo, &new.sha)?) {
        return Err(format!("{path}: a link leading out of the project"));
    }
    Ok(())
}

#[cfg(test)]
mod folded_tests {
    use super::Folded;

    #[test]
    fn a_place_is_taken_by_a_case_twin_a_folder_or_a_parent_file() {
        let mut folded = Folded::default();
        folded.count("src/Lib.rs", true);
        assert!(!folded.taken("src/Lib.rs", true), "the file itself");
        assert!(folded.taken("src/lib.rs", false), "a case twin");
        assert!(folded.taken("SRC", false), "a folder is there");
        assert!(
            folded.taken("src/lib.rs/more", false),
            "a file is in the way"
        );
        assert!(!folded.taken("src/other.rs", false));
        folded.count("src/Lib.rs", false);
        assert!(!folded.taken("src", false), "the folder went with its file");
    }
}
