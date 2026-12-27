//! Worktrees for parallel writing subagents. A writer subagent started with
//! `access: "write"` gets a new git worktree of every repository its delegator's folders are
//! in, on its own branch made from that repository's current `HEAD`; its file tools and
//! commands work there, so writers running together never edit the same files. When it stops
//! working, what it changed is committed on its branch (unless a permission rule or plan mode
//! forbids committing) and its report says how the branch integrates: the files, whether
//! merging it into the delegator's checkout is clean or conflicts, and whether it conflicts with
//! another writer's branch (all found with `git merge-tree`, which touches no checkout). The
//! merge itself is left to the delegator (or the user), with conflicts theirs to resolve; the
//! daemon never merges, resets, or checks out anything in the delegator's folders.
//!
//! Worktrees are made and removed with the session worktree rules ([`crate::worktrees`]): in
//! the place `[worktrees]` says (the repository's `.worktrees/<branch>` by default), kept for
//! the life of the session (so a finished writer can be resumed), recorded beside the session's
//! journal, and removed with `session.delete` and `remove_worktrees`, which keeps the branches.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use imperium_policy::permissions::{CallKind, Target, safety_floor};
use imperium_protocol::methods::SessionWorktree;
use imperium_tools::{WriterStart, WriterTrees};
use serde::{Deserialize, Serialize};

use crate::review::{Step, check_repository_config};
use crate::safe_git;

/// Most files a report lists by name.
const LISTED_FILES: usize = 12;
/// Longest a commit may take (a signing or credential program that waits for a person would
/// otherwise hold the writer's report for ever).
const COMMIT_SECONDS: u64 = 120;

/// One writer's worktrees as they are recorded.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    task: String,
    branch: String,
    /// The folders the writer works in (the delegator's, with each repository's replaced).
    folders: Vec<String>,
    /// The delegator's folder each of `folders` stands in for.
    #[serde(default)]
    parents: Vec<String>,
    trees: Vec<Tree>,
}

/// A writer's worktree of one repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Tree {
    /// The repository's folder (the delegator's checkout).
    repo: String,
    /// The worktree's top folder.
    root: String,
    /// The commit the branch was made from.
    base: String,
}

/// A writer's worktree as recorded, as the Worktrees pane lists it.
#[derive(Debug, Clone)]
pub(crate) struct RecordedWriter {
    pub(crate) task: String,
    /// The worktree's top folder, as recorded.
    pub(crate) root: String,
    /// The delegator's checkout the writer's branch merges into.
    pub(crate) repo: String,
    /// The commit the branch was made from.
    pub(crate) base: String,
}

/// Where the worktrees every session records are listed, asked afresh for each writer.
#[derive(Clone)]
pub struct RecordedPaths(std::sync::Arc<dyn Fn() -> Vec<String> + Send + Sync>);

impl RecordedPaths {
    pub fn new(list: impl Fn() -> Vec<String> + Send + Sync + 'static) -> Self {
        RecordedPaths(std::sync::Arc::new(list))
    }
}

impl std::fmt::Debug for RecordedPaths {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RecordedPaths")
    }
}

/// Makes and finishes the writer subagents' worktrees of one session.
#[derive(Debug)]
pub struct GitWriterTrees {
    session: String,
    /// The worktrees sessions record, counted against the limits; read for each new writer.
    recorded: Option<RecordedPaths>,
    /// Where and from what the writers' worktrees are made.
    layout: crate::worktrees::Layout,
    /// Where the writers' worktrees are recorded: beside the session's journal.
    registry: PathBuf,
    entries: Mutex<Vec<Entry>>,
}

/// Writes `entries` whole to a temporary file beside `registry` and moves it into place.
fn save_entries(registry: &Path, entries: &[Entry]) -> Result<(), String> {
    let text = serde_json::to_string(entries).map_err(|error| error.to_string())?;
    let temp = registry.with_extension("json.tmp");
    std::fs::write(&temp, text).map_err(|error| error.to_string())?;
    std::fs::rename(&temp, registry).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        error.to_string()
    })
}

fn registry_path(journal: &Path) -> PathBuf {
    journal.with_extension("writers.json")
}

fn corrupt_path(registry: &Path) -> PathBuf {
    registry.with_extension("json.corrupt")
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    safe_git::run(safe_git::command(dir).args(args)).map(|out| safe_git::text(&out))
}

/// The writers recorded in `path`. A record that cannot be read or parsed is reported, and a
/// corrupt one is kept beside the original (`.corrupt`) rather than overwritten.
fn load(path: &Path) -> Vec<Entry> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "could not read the writers' worktree record");
            return Vec::new();
        }
    };
    match serde_json::from_str(&text) {
        Ok(entries) => entries,
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "the writers' worktree record is corrupt; it is kept as .corrupt and the writers' worktrees must be removed by hand");
            let _ = std::fs::rename(path, corrupt_path(path));
            Vec::new()
        }
    }
}

/// The worktree `tree` of the writer `entry`, as a session worktree.
fn session_worktree(entry: &Entry, tree: &Tree) -> SessionWorktree {
    SessionWorktree {
        folder: tree.root.clone(),
        path: tree.root.clone(),
        branch: entry.branch.clone(),
        repo: tree.repo.clone(),
        base: Some(tree.base.clone()),
    }
}

fn session_worktrees(entries: &[Entry]) -> Vec<SessionWorktree> {
    entries
        .iter()
        .flat_map(|entry| entry.trees.iter().map(|tree| session_worktree(entry, tree)))
        .collect()
}

/// Whether the failure `<folder>: <why>` names `root`. The folder is the spelling git gave (a
/// macOS `/private/var` path, a Windows verbatim or forward-slashed one), so the two are
/// compared canonicalised, falling back to the text when a path cannot be resolved. A folder
/// may itself hold `: `, so every split point is tried.
fn failure_names_folder(failure: &str, root: &str) -> bool {
    let wanted = Path::new(root).canonicalize().ok();
    failure.match_indices(": ").any(|(at, _)| {
        let folder = &failure[..at];
        folder == root
            || wanted.as_ref().is_some_and(|wanted| {
                Path::new(folder).canonicalize().ok().as_ref() == Some(wanted)
            })
    })
}

/// Takes back worktrees made for a writer that could not be recorded: the worktrees go, and so
/// does the branch (it was just made and holds nothing).
fn undo(records: &[SessionWorktree], branch: &str) {
    crate::worktrees::remove(records);
    let mut repos: Vec<&str> = records.iter().map(|record| record.repo.as_str()).collect();
    repos.sort_unstable();
    repos.dedup();
    for repo in repos {
        let _ = git(Path::new(repo), &["branch", "-D", branch]);
        let _ = git(Path::new(repo), &["worktree", "prune"]);
    }
}

impl GitWriterTrees {
    /// The writers of session `session`, whose journal is `journal`; worktrees go under `dir`
    /// when it is given (else inside their repositories).
    pub fn new(session: &str, journal: &Path, dir: Option<PathBuf>) -> Self {
        let registry = registry_path(journal);
        // A resumed session finds its writers' worktrees again.
        let entries = load(&registry);
        GitWriterTrees {
            session: session.to_string(),
            layout: crate::worktrees::Layout::legacy(dir.as_deref()),
            recorded: None,
            registry,
            entries: Mutex::new(entries),
        }
    }

    /// The same writers with worktrees made as `layout` says (`[worktrees]` and the
    /// environment's own folder), in place of [`Self::new`]'s folder.
    #[must_use]
    pub fn with_layout(mut self, layout: crate::worktrees::Layout) -> Self {
        self.layout = layout;
        self
    }

    /// The same writers, counting the worktrees `recorded` lists (read afresh for each writer)
    /// as made by Imperium.
    #[must_use]
    pub fn with_recorded(mut self, recorded: RecordedPaths) -> Self {
        self.recorded = Some(recorded);
        self
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes the record whole to a temporary file and moves it into place, so a crash leaves
    /// the old record or the new one, never half of one.
    fn save(&self, entries: &[Entry]) -> Result<(), String> {
        save_entries(&self.registry, entries)
    }

    /// The worktrees of the writers recorded beside `journal`, as session worktrees to remove.
    pub fn recorded(journal: &Path) -> Vec<SessionWorktree> {
        session_worktrees(&load(&registry_path(journal)))
    }

    /// Removes the worktrees of the writers recorded beside `journal` (the session is being
    /// deleted), keeping their branches. What a writer left uncommitted is first committed on
    /// its branch, as well as that can be done, so removing the worktree loses nothing (a
    /// writer stopped part-way has not had its work committed yet). Returns the folders removed
    /// and the failures.
    pub fn remove_recorded(journal: &Path) -> (Vec<String>, Vec<String>) {
        let entries = load(&registry_path(journal));
        for entry in &entries {
            for tree in &entry.trees {
                let _ = commit_all(Path::new(&tree.root), &entry.task, &entry.branch);
            }
        }
        let outcome = crate::worktrees::remove(&session_worktrees(&entries));
        // Git forgets worktrees whose folder is gone.
        let mut repos: Vec<&str> = entries
            .iter()
            .flat_map(|entry| entry.trees.iter().map(|tree| tree.repo.as_str()))
            .collect();
        repos.sort_unstable();
        repos.dedup();
        for repo in repos {
            let _ = git(Path::new(repo), &["worktree", "prune"]);
        }
        outcome
    }

    /// Settles the record beside a deleted session's journal. Unless worktrees were asked to be
    /// removed and some could not be, it goes. Otherwise it is cut down to the writers whose
    /// worktrees are still there (those `failed` names, as `<folder>: <why>`), so it still names
    /// what has to be cleaned up by hand; writers whose worktrees were removed are not kept.
    pub fn settle(journal: &Path, remove_worktrees: bool, failed: &[String]) {
        if !remove_worktrees || failed.is_empty() {
            Self::forget(journal);
            return;
        }
        let registry = registry_path(journal);
        let mut entries = load(&registry);
        entries.retain(|entry| {
            entry.trees.iter().any(|tree| {
                failed
                    .iter()
                    .any(|failure| failure_names_folder(failure, &tree.root))
            })
        });
        if entries.is_empty() {
            Self::forget(journal);
        } else if let Err(error) = save_entries(&registry, &entries) {
            tracing::warn!(path = %registry.display(), %error, "could not cut down the writers' worktree record");
        }
    }

    /// Removes the worktrees of the writers recorded beside `journal` as automatic cleanup does
    /// ([`crate::worktrees::remove_unless_unmerged`]) and cuts the record down to the worktrees
    /// still there. What a finished writer left uncommitted is not committed first: with
    /// `keep_unmerged` that worktree stays, as it holds work.
    pub fn remove_recorded_unless_unmerged(
        journal: &Path,
        keep_unmerged: bool,
    ) -> crate::worktrees::Cleaned {
        let registry = registry_path(journal);
        let mut entries = load(&registry);
        let mut total = crate::worktrees::Cleaned::default();
        for entry in &mut entries {
            // One worktree at a time, so a removal is matched to the worktree it was for by
            // position, not by comparing the folder git reported with the recorded text (the
            // spelling differs by slashes, case and links).
            let mut left = Vec::new();
            for tree in std::mem::take(&mut entry.trees) {
                let record = session_worktree(entry, &tree);
                let cleaned = crate::worktrees::remove_unless_unmerged(
                    std::slice::from_ref(&record),
                    keep_unmerged,
                );
                if cleaned.removed.is_empty() {
                    left.push(tree);
                }
                total.removed.extend(cleaned.removed);
                total.kept.extend(cleaned.kept);
                total.failed.extend(cleaned.failed);
            }
            entry.trees = left;
        }
        entries.retain(|entry| !entry.trees.is_empty());
        if entries.is_empty() {
            Self::forget(journal);
        } else if let Err(error) = save_entries(&registry, &entries) {
            tracing::warn!(path = %registry.display(), %error, "could not cut down the writers' worktree record");
        }
        total
    }

    /// The writers' worktrees recorded beside `journal`, for the Worktrees pane.
    pub(crate) fn listed(journal: &Path) -> Vec<RecordedWriter> {
        load(&registry_path(journal))
            .into_iter()
            .flat_map(|entry| {
                let Entry { task, trees, .. } = entry;
                trees.into_iter().map(move |tree| RecordedWriter {
                    task: task.clone(),
                    root: tree.root,
                    repo: tree.repo,
                    base: tree.base,
                })
            })
            .collect()
    }

    /// Drops the worktree whose recorded folder is `root` from the record beside `journal` (it
    /// was removed from the Worktrees pane); a writer left with no worktree goes with it.
    pub(crate) fn forget_tree(journal: &Path, root: &str) {
        let registry = registry_path(journal);
        let mut entries = load(&registry);
        for entry in &mut entries {
            entry.trees.retain(|tree| tree.root != root);
        }
        entries.retain(|entry| !entry.trees.is_empty());
        if entries.is_empty() {
            Self::forget(journal);
        } else if let Err(error) = save_entries(&registry, &entries) {
            tracing::warn!(path = %registry.display(), %error, "could not cut down the writers' worktree record");
        }
    }

    /// Forgets the record beside `journal` (the session was deleted).
    pub fn forget(journal: &Path) {
        let registry = registry_path(journal);
        let _ = std::fs::remove_file(corrupt_path(&registry));
        let _ = std::fs::remove_file(registry);
    }
}

/// What merging one commit into another would do.
enum Merge {
    Clean,
    Conflicts(Vec<String>),
    Unknown(String),
}

/// Merges `theirs` into `ours` in memory (`git merge-tree`, both commits): no checkout, index or
/// ref is touched, so the answer costs nobody anything.
fn merge_check(repo: &Path, ours: &str, theirs: &str) -> Merge {
    let output = safe_git::output(safe_git::command(repo).args([
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        ours,
        theirs,
    ]));
    match output {
        Ok(out) if out.status.success() => Merge::Clean,
        Ok(out) if out.status.code() == Some(1) => {
            // The merged tree's id, then the conflicted files.
            let text = String::from_utf8_lossy(&out.stdout);
            Merge::Conflicts(
                text.lines()
                    .skip(1)
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(str::to_string)
                    .collect(),
            )
        }
        Ok(out) => {
            // The repository's own merge drivers are turned off in the daemon's git, so a merge
            // reaching a file that uses one fails ("cannot spawn") instead of running it.
            let drivers = safe_git::neutralised_merge_drivers(repo);
            if drivers.is_empty() {
                Merge::Unknown(String::from_utf8_lossy(&out.stderr).trim().to_string())
            } else {
                Merge::Unknown(merge_driver_refusal(&drivers))
            }
        }
        Err(error) => Merge::Unknown(error.to_string()),
    }
}

/// Why a merge check failed in a repository that sets its own merge `drivers`.
fn merge_driver_refusal(drivers: &[String]) -> String {
    format!(
        "this repository's own config sets the merge driver {}, a program Imperium does not \
         run, so git merge-tree could not merge the files that use it",
        drivers.join(", ")
    )
}

/// Runs `command` for at most `seconds`; it is killed when it takes longer.
fn run_for(command: &mut Command, seconds: u64) -> Result<(), String> {
    safe_git::run_until(command, None, Instant::now() + Duration::from_secs(seconds))
        .map(|_| ())
        .map_err(|error| {
            if error.contains("did not finish") {
                format!("git did not finish within {seconds} seconds")
            } else {
                error
            }
        })
}

/// Commits everything changed in the worktree at `root` on its branch `branch` (nothing when
/// there is nothing to commit), except files the safety floor covers (secrets), which stay
/// uncommitted. Returns the commit the branch is at and the files held back.
fn commit_all(root: &Path, task: &str, branch: &str) -> Result<(String, Vec<String>), String> {
    // The writer may have switched branches (or detached HEAD); committing then would put its
    // work on a branch that is not its own.
    let wanted = format!("refs/heads/{branch}");
    let on = git(root, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
    if on != wanted {
        let shown = if on.is_empty() {
            "a detached HEAD".to_string()
        } else {
            on
        };
        return Err(format!(
            "the worktree is on {shown} instead of its branch {branch}"
        ));
    }
    check_repository_config(root, Step::Commit, "commit it")?;
    git(root, &["add", "-A"])?;
    // Files that hold secrets are not committed for the writer. The names are read separated by
    // NULs, so a name with unusual characters (which git would otherwise quote) is checked as it
    // is written.
    let staged_names = git(
        root,
        &["diff", "--cached", "-z", "--name-only", "--no-ext-diff"],
    )?;
    let held: Vec<String> = staged_names
        .split('\0')
        .filter(|name| !name.is_empty())
        .filter(|name| {
            safety_floor(
                CallKind::Edit,
                &Target::Path {
                    absolute: format!("/{name}"),
                    relative: None,
                },
            )
        })
        .map(str::to_string)
        .collect();
    if !held.is_empty() {
        let mut reset = safe_git::command(root);
        reset.args(["reset", "-q", "HEAD", "--"]).args(&held);
        safe_git::run(&mut reset)?;
    }
    let staged = safe_git::output(safe_git::command(root).args([
        "diff",
        "--cached",
        "--quiet",
        "--no-ext-diff",
        "--no-textconv",
    ]))
    .map_err(|error| error.to_string())?;
    if staged.status.code() == Some(1) {
        let message = format!("Writer subagent {task}");
        let mut commit = safe_git::command(root);
        // Never signed (a signing program may wait for a person); a machine without a git
        // identity still commits, as Imperium.
        commit.args(["-c", "commit.gpgsign=false"]);
        let identified = git(root, &["config", "user.email"]).is_ok_and(|email| !email.is_empty());
        if !identified {
            commit.args([
                "-c",
                "user.name=Imperium",
                "-c",
                "user.email=imperium@localhost",
            ]);
        }
        commit.args(["commit", "--no-verify", "--quiet", "-m", &message]);
        run_for(&mut commit, COMMIT_SECONDS)?;
    } else if !staged.status.success() {
        return Err(String::from_utf8_lossy(&staged.stderr).trim().to_string());
    }
    Ok((git(root, &["rev-parse", "HEAD"])?, held))
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(8)]
}

/// The files with uncommitted changes in the checkout at `repo`.
fn dirty_files(repo: &Path) -> Vec<String> {
    let out =
        safe_git::run(safe_git::status(repo).arg("--untracked-files=all")).unwrap_or_default();
    String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|line| line.get(3..))
        .map(|path| {
            path.rsplit(" -> ")
                .next()
                .unwrap_or(path)
                .trim_matches('"')
                .to_string()
        })
        .collect()
}

/// The commit `branch` is at in `repo`, when it has commits beyond `base`.
fn tip_beyond(repo: &Path, branch: &str, base: &str) -> Option<String> {
    let tip = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}^{{commit}}"),
        ],
    )
    .ok()?;
    let ahead = git(repo, &["rev-list", "--count", &format!("{base}..{tip}")]).ok()?;
    (ahead.parse::<u64>().unwrap_or(0) > 0).then_some(tip)
}

/// The report for one worktree: its commit, files, and merge outlook.
fn report_tree(entry: &Entry, tree: &Tree, others: &[Entry], commit: bool) -> String {
    let root = Path::new(&tree.root);
    let repo = Path::new(&tree.repo);
    if !commit {
        return format!(
            "Branch {} ({}): not committed, because a permission rule (git_commit) or plan mode \
             forbids committing. The writer's changes stay uncommitted in that worktree, which \
             stays; commit them there or let the user review them.",
            entry.branch, tree.root
        );
    }
    let (head, held) = match commit_all(root, &entry.task, &entry.branch) {
        Ok(done) => done,
        Err(error) => {
            return format!(
                "Branch {} in {} could not be committed ({error}); its changes are in the \
                 worktree, which stays.",
                entry.branch, tree.root
            );
        }
    };
    let held_note = if held.is_empty() {
        String::new()
    } else {
        format!(
            "\nNot committed (they look like secrets; left in the worktree): {}.",
            held.join(", ")
        )
    };
    let files = git(
        root,
        &[
            "diff",
            "--name-status",
            "--no-renames",
            "--no-ext-diff",
            &tree.base,
            &head,
        ],
    )
    .unwrap_or_default();
    let lines: Vec<&str> = files.lines().collect();
    if lines.is_empty() {
        return format!(
            "Branch {} ({}): the writer changed no files; there is nothing to merge.{held_note}",
            entry.branch, tree.root
        );
    }
    let mut listed: Vec<String> = lines
        .iter()
        .take(LISTED_FILES)
        .map(|line| line.replacen('\t', " ", 1))
        .collect();
    if lines.len() > LISTED_FILES {
        listed.push(format!("... and {} more", lines.len() - LISTED_FILES));
    }
    let parent = git(repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let parent_head = git(repo, &["rev-parse", "HEAD"]).unwrap_or_default();
    let mut outlook = match merge_check(repo, &parent_head, &head) {
        Merge::Clean => format!(
            "It merges cleanly into {parent} ({}) as it is now: run `git merge --no-ff {}` in {}.",
            short(&parent_head),
            entry.branch,
            tree.repo
        ),
        Merge::Conflicts(files) => format!(
            "It does NOT merge cleanly into {parent} ({}): conflicts in {}. Nothing was \
             merged; merge it yourself in {} and resolve them, or ask the writer to rework \
             its change.",
            short(&parent_head),
            files.join(", "),
            tree.repo
        ),
        Merge::Unknown(why) => format!(
            "Whether it merges into {parent} could not be checked ({why}); merge it yourself \
             in {} with `git merge --no-ff {}`.",
            tree.repo, entry.branch
        ),
    };
    // Writers' branches that changed something are compared too: two clean merges can still
    // collide with each other.
    for other in others {
        for other_tree in other.trees.iter().filter(|other| other.repo == tree.repo) {
            let Some(tip) = tip_beyond(repo, &other.branch, &other_tree.base) else {
                continue;
            };
            if let Merge::Conflicts(files) = merge_check(repo, &tip, &head) {
                outlook.push_str(&format!(
                    "\nIt conflicts with writer {} (branch {}) in {}: merge one of them first, \
                     then have the other reworked on top of it.",
                    other.task,
                    other.branch,
                    files.join(", ")
                ));
            }
        }
    }
    // The delegator's own uncommitted edits can make the merge refuse, or get mixed in.
    let dirty = dirty_files(repo);
    let clash: Vec<&str> = lines
        .iter()
        .filter_map(|line| line.split_once('\t').map(|(_, name)| name))
        .filter(|name| dirty.iter().any(|path| path.as_str() == *name))
        .collect();
    if !clash.is_empty() {
        outlook.push_str(&format!(
            "\nCaution: {} has uncommitted changes in files this branch also changes ({}); \
             commit or stash them before merging.",
            tree.repo,
            clash.join(", ")
        ));
    }
    format!(
        "Branch {} ({}) holds the writer's work as commit {}, {} file(s) changed:\n{}\n{outlook}{held_note}",
        entry.branch,
        tree.root,
        short(&head),
        lines.len(),
        listed.join("\n")
    )
}

impl WriterTrees for GitWriterTrees {
    fn start(&self, task: &str, folders: &[PathBuf]) -> Result<Option<WriterStart>, String> {
        let shown: Vec<String> = folders
            .iter()
            .map(|folder| safe_git::plain(folder).display().to_string())
            .collect();
        // A repository with no commit yet has nothing to start a worktree from.
        for folder in &shown {
            if let Some(top) = safe_git::toplevel(Path::new(folder))
                && safe_git::head(&top).is_none()
            {
                return Ok(None);
            }
        }
        let branch = format!(
            "{}{}-{task}",
            self.layout.prefix,
            &self.session[..self.session.len().min(8)]
        );
        // The sessions' records as they are now, and this session's other writers: what counts
        // against the limits is not what it was when the session started.
        let mut layout = self.layout.for_task(task);
        if let Some(recorded) = &self.recorded {
            layout.recorded = (recorded.0)();
        }
        layout.recorded.extend(
            self.entries()
                .iter()
                .flat_map(|entry| entry.trees.iter().map(|tree| tree.root.clone())),
        );
        let (used, records) = crate::worktrees::create(&shown, &branch, &layout)?;
        if records.is_empty() {
            return Ok(None);
        }
        let mut trees: Vec<Tree> = Vec::new();
        let mut uncommitted = Vec::new();
        for record in &records {
            let repo = Path::new(&record.repo);
            let root = match crate::worktrees::registered_root(repo, Path::new(&record.path)) {
                Ok(root) => root,
                Err(error) => {
                    // Not recorded, so it would never be cleaned: take it back out.
                    undo(&records, &branch);
                    return Err(error);
                }
            };
            if trees.iter().any(|tree| tree.root == root) {
                continue;
            }
            let base = match git(Path::new(&root), &["rev-parse", "HEAD"]) {
                Ok(base) => base,
                Err(error) => {
                    undo(&records, &branch);
                    return Err(error);
                }
            };
            if safe_git::run(&mut safe_git::status(repo))
                .is_ok_and(|status| !safe_git::text(&status).is_empty())
            {
                uncommitted.push(record.repo.clone());
            }
            trees.push(Tree {
                repo: record.repo.clone(),
                root,
                base,
            });
        }
        let entry = Entry {
            task: task.to_string(),
            branch: branch.clone(),
            folders: used.clone(),
            parents: shown.clone(),
            trees,
        };
        {
            let mut entries = self.entries();
            entries.push(entry);
            if let Err(error) = self.save(&entries) {
                entries.pop();
                drop(entries);
                undo(&records, &branch);
                return Err(format!(
                    "could not record the writer's worktrees ({error}); none was made"
                ));
            }
        }
        let notice = if uncommitted.is_empty() {
            String::new()
        } else {
            format!(
                "{} has uncommitted changes, which the writer's worktree does not hold (it \
                 starts from the last commit)",
                uncommitted.join(", ")
            )
        };
        Ok(Some(WriterStart {
            folders: used.into_iter().map(PathBuf::from).collect(),
            parents: shown.into_iter().map(PathBuf::from).collect(),
            branch,
            notice,
        }))
    }

    fn adopt_pool(&self, task: &str, folders: &[PathBuf]) -> Result<Option<WriterStart>, String> {
        let plain = !task.is_empty()
            && task
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !plain {
            return Err("not a task id".into());
        }
        let result = format!("refs/pool/{task}/result^{{commit}}");
        let imported = |repo: &Path| git(repo, &["rev-parse", "--verify", "--quiet", &result]).ok();
        if !folders.iter().any(|folder| imported(folder).is_some()) {
            return Ok(None);
        }
        let Some(start) = self.start(task, folders)? else {
            return Ok(None);
        };
        let trees = self
            .entries()
            .iter()
            .find(|entry| entry.task == task)
            .map(|entry| entry.trees.clone())
            .unwrap_or_default();
        // The base stays the delegator's commit, so the report shows the worker's changes.
        for tree in trees {
            if let Some(tip) = imported(Path::new(&tree.repo)) {
                git(Path::new(&tree.root), &["reset", "--hard", &tip])?;
            }
        }
        Ok(Some(start))
    }

    fn is_writer(&self, task: &str) -> bool {
        self.entries().iter().any(|entry| entry.task == task)
    }

    fn resume(&self, task: &str) -> Option<WriterStart> {
        let entries = self.entries();
        let entry = entries.iter().find(|entry| entry.task == task)?;
        let folders: Vec<PathBuf> = entry.folders.iter().map(PathBuf::from).collect();
        if !folders.iter().all(|folder| folder.is_dir()) {
            return None;
        }
        let parents: Vec<PathBuf> = if entry.parents.len() == folders.len() {
            entry.parents.iter().map(PathBuf::from).collect()
        } else {
            folders.clone()
        };
        Some(WriterStart {
            folders,
            parents,
            branch: entry.branch.clone(),
            notice: String::new(),
        })
    }

    fn finish(&self, task: &str, commit: bool) -> String {
        let (entry, others) = {
            let entries = self.entries();
            let Some(entry) = entries.iter().find(|entry| entry.task == task).cloned() else {
                return String::new();
            };
            let others: Vec<Entry> = entries
                .iter()
                .filter(|other| other.task != task)
                .cloned()
                .collect();
            (entry, others)
        };
        entry
            .trees
            .iter()
            .map(|tree| report_tree(&entry, tree, &others, commit))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_pool_writer_gets_a_worktree_at_the_imported_tip() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        set(&repo, &["init", "-q"]);
        std::fs::write(repo.join("a.txt"), "one").unwrap();
        set(&repo, &["add", "a.txt"]);
        set(&repo, &["commit", "-qm", "one"]);
        std::fs::write(repo.join("a.txt"), "from the worker").unwrap();
        set(&repo, &["commit", "-qam", "two"]);
        set(&repo, &["update-ref", "refs/pool/task-1/result", "HEAD"]);
        set(&repo, &["reset", "-q", "--hard", "HEAD~1"]);

        let journal = dir.path().join("session.jsonl");
        let made = |trees: &GitWriterTrees, task| {
            trees.adopt_pool(task, std::slice::from_ref(&repo)).unwrap()
        };
        let trees = GitWriterTrees::new("session", &journal, Some(dir.path().join("trees")));
        assert!(
            made(&trees, "task-2").is_none(),
            "nothing was imported for it"
        );
        let start = made(&trees, "task-1").unwrap();
        let text = std::fs::read_to_string(start.folders[0].join("a.txt")).unwrap();
        assert_eq!(text, "from the worker");
    }

    #[test]
    fn a_repositorys_own_merge_driver_is_named_when_the_merge_check_cannot_run_it() {
        let dir = tempfile::tempdir().unwrap();
        let top = safe_git::plain(&dir.path().canonicalize().unwrap());
        set(&top, &["init", "-q"]);
        set(&top, &["config", "core.autocrlf", "false"]);
        std::fs::write(top.join(".gitattributes"), "*.txt merge=ours\n").unwrap();
        std::fs::write(top.join("a.txt"), "base\n").unwrap();
        set(&top, &["add", "-A"]);
        set(&top, &["commit", "-q", "-m", "base"]);
        set(&top, &["checkout", "-q", "-b", "other"]);
        std::fs::write(top.join("a.txt"), "other\n").unwrap();
        set(&top, &["commit", "-q", "-am", "other"]);
        set(&top, &["checkout", "-q", "main"]);
        std::fs::write(top.join("a.txt"), "main\n").unwrap();
        set(&top, &["commit", "-q", "-am", "main"]);
        // A legitimate driver, as repositories set them: keep our side.
        set(&top, &["config", "merge.ours.driver", "true"]);

        // The driver (`true`, which keeps our side) would make the merge clean, so it never
        // runs. Older git fails the merge on the emptied driver ("cannot spawn"), which the
        // report names; newer git takes an empty driver as none and merges as text.
        match merge_check(&top, "main", "other") {
            Merge::Unknown(why) => {
                assert!(why.contains("merge driver merge.ours.driver"), "{why}");
                assert!(why.contains("does not run"), "{why}");
            }
            Merge::Conflicts(files) => assert_eq!(files, ["a.txt"]),
            Merge::Clean => panic!("the repository's merge driver ran"),
        }
        // The message names each driver.
        let why = merge_driver_refusal(&["merge.ours.driver".to_string()]);
        assert!(why.contains("merge driver merge.ours.driver"), "{why}");

        // Without the driver the same merge is an ordinary conflict.
        set(&top, &["config", "--unset", "merge.ours.driver"]);
        assert!(matches!(
            merge_check(&top, "main", "other"),
            Merge::Conflicts(_)
        ));
    }

    #[test]
    fn a_removed_writer_worktree_leaves_the_record_however_its_folder_is_spelled() {
        let dir = tempfile::tempdir().unwrap();
        let top = safe_git::plain(&dir.path().canonicalize().unwrap());
        set(&top, &["init", "-q"]);
        set(&top, &["config", "core.autocrlf", "false"]);
        std::fs::write(top.join("a.txt"), "a\n").unwrap();
        set(&top, &["add", "-A"]);
        set(&top, &["commit", "-q", "-m", "init"]);
        let (_, records) = crate::worktrees::create(
            &[top.display().to_string()],
            "imperium/w",
            &crate::worktrees::Layout::legacy(None),
        )
        .unwrap();
        let root = records[0].path.clone();
        // Recorded with a spelling git never reports (a trailing `.`), as a Windows path may
        // differ in case or slashes.
        let entry = Entry {
            task: "t".into(),
            branch: "imperium/w".into(),
            folders: Vec::new(),
            parents: Vec::new(),
            trees: vec![Tree {
                repo: top.display().to_string(),
                root: format!("{root}{}.", std::path::MAIN_SEPARATOR),
                base: records[0].base.clone().unwrap(),
            }],
        };
        let state = tempfile::tempdir().unwrap();
        let journal = state.path().join("s.jsonl");
        save_entries(&registry_path(&journal), &[entry]).unwrap();

        let cleaned = GitWriterTrees::remove_recorded_unless_unmerged(&journal, true);
        assert_eq!(cleaned.removed.len(), 1, "{cleaned:?}");
        assert!(!Path::new(&root).exists(), "the worktree is gone");
        assert!(
            !registry_path(&journal).exists(),
            "and so is its record, which would otherwise name a folder that is not there"
        );
    }
}
