//! `session.merge`: a branch's file changes, applied to the session it was branched from.
//!
//! The branch (made with its own worktree) recorded the files of its branch point as a commit
//! on a private ref. For each repository, the source's files now (`ours`, snapshotted) and the
//! branch's committed state (`theirs`, its worktree's HEAD) are merged three ways against that
//! base in git objects ([`crate::merge`]); a branch with uncommitted changes in any of its
//! worktrees is refused, naming them. The source's index, HEAD and branches are never touched.
//! Every repository
//! is merged in memory first, and nothing is written when any file conflicts (or would be
//! written over an ignored file), a file the safety floor guards (`.env`, keys) would change, or
//! a repository could not be merged. Otherwise, holding the source's checkpoint lock so no turn
//! starts meanwhile, every repository's merge is checked against the disk before any is
//! written; then a checkpoint of the source is taken, so `session.rewind` undoes the merge, and
//! the changed files are written. Conversations are not merged: the source's journal gets a
//! notice, and its agent a short report at its next turn.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use imperium_policy::permissions::{CallKind, Target, safety_floor};
use imperium_protocol::methods::{
    MergeRepo, SessionCheckpoint, SessionMergeParams, SessionMergeResult, SessionWorktree,
};
use imperium_protocol::session::{AgentEvent, ROOT_AGENT, SessionEvent, SessionStatus};

use super::worktree_pane::WriterBranch;
use super::{DaemonState, Placement, same_path};
use crate::checkpoints::{self, Files};
use crate::merge::{self, BranchBase, Checked, Outcome};
use crate::safe_git;

/// How much of the branch's last reply the source's agent is told.
const REPLY_CHARS: usize = 2_000;

/// How many changed files the report to the source's agent names.
const NAMED_FILES: usize = 40;

/// Makes each merge's temporary index names its own.
static MERGES: AtomicU64 = AtomicU64::new(0);

/// One repository's merge, worked out and not yet written.
pub(super) struct Plan {
    top: PathBuf,
    ours: Files,
    tree: String,
}

impl Plan {
    /// The paths where the files the merge was worked out from are not the worktree's HEAD
    /// ([`merge::differs_from_head`]).
    pub(super) fn uncommitted(&self) -> Result<Vec<String>, String> {
        merge::differs_from_head(&self.top, &self.ours)
    }
}

impl DaemonState {
    /// `session.merge`.
    pub(crate) fn merge_branch(
        &self,
        params: &SessionMergeParams,
    ) -> Result<SessionMergeResult, String> {
        let branch = params.session_id.as_str();
        if self.is_archived(branch) {
            return Err("the branch is archived; unarchive it first".into());
        }
        let branch_session = self
            .session(branch)
            .ok_or_else(|| format!("no running session {branch}"))?;
        let branch_placement = self.placement(branch);
        let source = branch_placement
            .branched_from
            .as_ref()
            .map(|origin| origin.session_id.clone())
            .ok_or(
                "this session was not branched from another, so there is nothing to merge into",
            )?;
        // What the branch saved to memory meanwhile is not lost with a source that cannot
        // come back: it merges by itself.
        if self.never_mergeable(&source) {
            let waiting =
                imperium_memory::overlay::Overlay::new(self.paths.data_dir(), branch).list();
            if !waiting.is_empty() {
                let mut result = nothing("");
                result.nothing_to_merge = None;
                result.merged = self.merge_memory(branch, branch, &branch_session, params.dry_run);
                if result.merged && params.archive_branch {
                    result.archived = self.archive(branch).is_ok();
                }
                return Ok(result);
            }
        }
        if self.is_archived(&source) {
            return Err("the session it was branched from is archived; unarchive it first".into());
        }
        let source_session = self
            .session(&source)
            .ok_or_else(|| format!("the session it was branched from ({source}) is gone"))?;
        let source_placement = self.placement(&source);
        for (id, session) in [
            (branch, &branch_session),
            (source.as_str(), &source_session),
        ] {
            if self.turn_running(id, session) {
                return Err(format!(
                    "a turn is running in session {id}; wait for it to finish or stop it first"
                ));
            }
        }
        background_idle(&source, &source_session)?;
        // Worktrees of its own: a branch on its source's folders shares every file with it.
        let own = branch_placement.worktrees.iter().any(|tree| {
            !source_placement
                .worktrees
                .iter()
                .any(|other| other.path == tree.path)
        });
        // A branch's waiting memory changes merge whatever happens to the files, unless the
        // files are refused or conflict (MG/6).
        let waiting = imperium_memory::overlay::Overlay::new(self.paths.data_dir(), branch).list();
        let memory_only = |mut result: SessionMergeResult| {
            result.nothing_to_merge = None;
            result.merged = self.merge_memory(branch, &source, &source_session, params.dry_run);
            if result.merged && params.archive_branch {
                result.archived = self.archive(branch).is_ok();
            }
            Ok(result)
        };
        if !own {
            if !waiting.is_empty() {
                return memory_only(nothing(""));
            }
            return Ok(nothing(
                "the branch works in the same folders as its source, so there is nothing to merge",
            ));
        }
        if !waiting.is_empty()
            && (branch_placement.branch_base.is_empty() || self.checkpoints_of(&source).is_none())
        {
            return memory_only(nothing(""));
        }
        if branch_placement.branch_base.is_empty() {
            return Err(
                "this branch was made before merging was possible; compare the files in \
                        the review pane"
                    .into(),
            );
        }

        // Refused before a dry run answers too, so a merge that would be refused is not offered.
        let checkpoints = self.checkpoints_of(&source).ok_or(
            "the session it was branched from keeps no checkpoints (sessions.checkpoints), so a \
             merge into it could not be undone and was not made",
        )?;
        // Only the branch's committed state is merged, so its worktrees must hold nothing
        // uncommitted.
        refuse_uncommitted(&branch_placement)?;

        // Each repository, merged in memory.
        let (repos, plans) = self.work_out_merges(
            branch,
            &branch_placement,
            &source_placement,
            &branch_placement.branch_base,
        );
        let blocked = blocks(&repos);
        let changed: usize = repos.iter().map(|repo| repo.changed.len()).sum();
        let mut result = SessionMergeResult {
            merged: false,
            nothing_to_merge: None,
            repos,
            checkpoint: None,
            archived: false,
        };
        if blocked {
            return Ok(result);
        }
        if changed == 0 {
            if !waiting.is_empty() {
                return memory_only(result);
            }
            result.nothing_to_merge =
                Some("the branch changed no file its source does not already have".into());
            return Ok(result);
        }
        if params.dry_run {
            self.merge_memory(branch, &source, &source_session, true);
            return Ok(result);
        }

        // Under the source's checkpoint lock: every repository checked, then a checkpoint of
        // the source, so a rewind undoes the merge, then the writes (put back from that
        // checkpoint if one fails). The errors are worded for the user.
        let title = self.summary(&branch_session).title;
        let title = if title.trim().is_empty() {
            "(untitled branch)".to_string()
        } else {
            title.lines().next().unwrap_or_default().trim().to_string()
        };
        let tops: Vec<PathBuf> = plans.iter().map(|plan| plan.top.clone()).collect();
        let done = checkpoints.merge_files(
            &tops,
            &format!("Merge of branch {title}"),
            || {
                background_idle(&source, &source_session)?;
                check_all(&plans)
            },
            |checked| write_all(&checked),
        )?;
        let Some((checkpoint, ())) = done else {
            if !waiting.is_empty() {
                for repo in &mut result.repos {
                    repo.changed.clear();
                }
                return memory_only(result);
            }
            result.nothing_to_merge =
                Some("the source already has every file the branch changed".into());
            for repo in &mut result.repos {
                repo.changed.clear();
            }
            return Ok(result);
        };
        result.checkpoint = Some(checkpoint.number);
        result.merged = true;

        // Tell the source: its journal, and its agent at its next turn.
        let files: Vec<&str> = result
            .repos
            .iter()
            .flat_map(|repo| repo.changed.iter().map(String::as_str))
            .collect();
        source_session.notify(SessionEvent::Notice {
            message: format!("Merged branch {title}: {} files", files.len()),
        });
        let reply = last_reply(&branch_session.subscribe_with_history().0);
        source_session.report(&report(&title, &files, reply.as_deref()));
        // After the files, and before an archive: what is left waiting stays with the branch.
        self.merge_memory(branch, &source, &source_session, false);
        if params.archive_branch {
            result.archived = self.archive(branch).is_ok();
            if result.archived {
                let skipped = result
                    .repos
                    .iter()
                    .any(|repo| !repo.skipped_submodules.is_empty());
                self.clean_merged_worktrees(branch, &branch_placement, &source_placement, skipped);
            }
        }
        Ok(result)
    }

    /// The shared memory a session's waiting changes are applied to, its history kept under
    /// `tool`.
    pub(crate) fn shared_memory(
        &self,
        session: &str,
        tool: &str,
    ) -> (
        imperium_memory::Store,
        Option<imperium_memory::environment::EnvironmentMemory>,
    ) {
        let data = self.paths.data_dir();
        let by = imperium_memory::change::By {
            tool: tool.to_string(),
            session: Some(session.to_string()),
            agent: None,
        };
        let store = imperium_memory::Store::new(data)
            .with_sink(crate::memory_history::sink(data))
            .by(by.clone());
        let environment = self
            .placement(session)
            .environment_id
            .filter(|id| crate::workspaces::safe_id(id))
            .and_then(|id| {
                let file = crate::workspaces::memory_file(&self.workspaces_root(), &id)?;
                let memory = imperium_memory::environment::EnvironmentMemory::new(file)
                    .with_sink(id, crate::memory_history::sink(data));
                Some(memory.by(by))
            });
        (store, environment)
    }

    /// Applies the waiting memory changes of the branch `branch` to the shared memory, as far as
    /// they do not conflict, and says so in the source. A dry run only names them. Whether
    /// anything was applied. Asking to merge is the user's approval; a change that looks like a
    /// secret is refused by the store.
    /// Whether nothing can ever be merged into session `id`: it was imported, so it never
    /// runs, or it has no record any more.
    pub(super) fn never_mergeable(&self, id: &str) -> bool {
        self.session_record(id)
            .is_none_or(|record| !record["imported_from"].is_null())
    }

    fn merge_memory(
        &self,
        branch: &str,
        source: &str,
        source_session: &imperium_engine::Session,
        dry_run: bool,
    ) -> bool {
        let data = self.paths.data_dir();
        let overlay = imperium_memory::overlay::Overlay::new(data, branch);
        let waiting = overlay.list();
        if waiting.is_empty() {
            return false;
        }
        let notify = |message: String| source_session.notify(SessionEvent::Notice { message });
        if dry_run {
            let names: Vec<&str> = waiting.iter().map(|change| change.name.as_str()).collect();
            notify(format!(
                "Merging would apply these memory changes: {}",
                names.join(", ")
            ));
            return false;
        }
        let (store, environment) = self.shared_memory(source, "session.merge");
        match overlay.apply(&store, environment.as_ref(), |_| true) {
            Ok(done) => {
                if !done.applied.is_empty() {
                    notify(format!(
                        "Merged memory changes: {}",
                        done.applied.join(", ")
                    ));
                }
                if !done.conflicts.is_empty() {
                    notify(format!(
                        "Memory changed since the branch read it, so these were left waiting \
                         with the branch: {}",
                        done.conflicts.join(", ")
                    ));
                }
                !done.applied.is_empty()
            }
            Err(error) => {
                notify(format!(
                    "The branch's memory changes were not all applied: {error}"
                ));
                false
            }
        }
    }

    /// With `worktrees.cleanup = "on-merge"`, removes the worktrees of its own that the branch
    /// `branch` worked in, once it is archived (a running session is never left without its
    /// folder): everything in them that the merge read was merged into the source's files, and
    /// the branch stays. Worktrees another session still works in are left alone, and so is one
    /// that holds work the merge did not carry (commits, a checked-out submodule; with
    /// `keep_unmerged` or not), and every one when the merge skipped a submodule. A session the
    /// archive worker is cleaning is left to it; each removal first checks the branch is still
    /// archived.
    fn clean_merged_worktrees(
        &self,
        branch: &str,
        branch_placement: &Placement,
        source_placement: &Placement,
        skipped_submodules: bool,
    ) {
        if self.worktree_settings().worktrees.cleanup != imperium_config::WorktreeCleanup::OnMerge {
            return;
        }
        if skipped_submodules {
            tracing::info!(
                session = %branch,
                "the merge skipped a submodule: the branch's worktrees are kept"
            );
            return;
        }
        let Some(_claim) = self.claim_cleanup(branch) else {
            return;
        };
        let others = self.worktree_paths_in_use_except(branch);
        let own: Vec<SessionWorktree> = branch_placement
            .worktrees
            .iter()
            .filter(|tree| {
                !source_placement
                    .worktrees
                    .iter()
                    .any(|other| other.path == tree.path)
                    && !others.iter().any(|path| same_path(path, &tree.path))
            })
            .cloned()
            .collect();
        let mut cleaned = crate::worktrees::Cleaned::default();
        for tree in &own {
            // Folders of one worktree (a record per environment folder) go with it once.
            if cleaned
                .removed
                .iter()
                .any(|root| same_path(root, &tree.path) || Path::new(&tree.path).starts_with(root))
            {
                continue;
            }
            if !self.still_archived(branch) {
                return;
            }
            let one = crate::worktrees::remove_unless_unmerged(std::slice::from_ref(tree), true);
            cleaned.removed.extend(one.removed);
            cleaned.kept.extend(one.kept);
            cleaned.failed.extend(one.failed);
        }
        if !cleaned.kept.is_empty() || !cleaned.failed.is_empty() {
            tracing::info!(
                session = %branch,
                kept = ?cleaned.kept,
                failed = ?cleaned.failed,
                "worktrees kept after merging the branch"
            );
        }
        for tree in own.iter().filter(|tree| {
            cleaned
                .removed
                .iter()
                .any(|root| same_path(root, &tree.path) || Path::new(&tree.path).starts_with(root))
        }) {
            self.drop_recorded(branch, &tree.path);
        }
    }

    /// `worktrees.merge` of a writer's worktree: its branch's commits applied to the files of
    /// the delegator session, three ways against the commit the branch started from, the way
    /// `session.merge` applies a branch: nothing written when any file conflicts, stands in the
    /// way on disk or is a secret, and, under the delegator's checkpoint lock, every file checked
    /// again, a checkpoint of the delegator (`session.rewind` undoes it), then the writes, put
    /// back if one fails. Refused while a turn or a background command runs in the delegator
    /// and while the writer's worktree has changes its branch lacks (uncommitted files, a
    /// checked-out submodule).
    pub(super) fn merge_writer(
        &self,
        delegator: &str,
        writer: &WriterBranch,
        dry_run: bool,
    ) -> Result<SessionMergeResult, String> {
        if self.is_archived(delegator) {
            return Err("the writer's session is archived; unarchive it first".into());
        }
        let session = self.session(delegator).ok_or_else(|| {
            format!("the writer's session ({delegator}) is not running; resume it first")
        })?;
        if self.turn_running(delegator, &session) {
            return Err(format!(
                "a turn is running in session {delegator}; wait for it to finish or stop it first"
            ));
        }
        background_idle(delegator, &session)?;
        let top = safe_git::toplevel(Path::new(&writer.repo))
            .ok_or_else(|| format!("{} is not a git working tree on this machine", writer.repo))?;
        // Only the branch's commits are merged: work left uncommitted, or inside a checked-out
        // submodule, would silently be left out.
        let root = Path::new(&writer.root);
        if crate::worktrees::has_populated_submodule(root) {
            return Err(
                "the writer's worktree has a checked-out submodule, whose changes merging its \
                 branch would leave out; merge it by hand with git"
                    .into(),
            );
        }
        let dirty = merge::uncommitted(root)?;
        if !dirty.is_empty() {
            return Err(format!(
                "the writer's worktree has uncommitted changes ({}), which merging its branch \
                 would leave out; commit or discard them first",
                dirty.join(", ")
            ));
        }
        merge::require_git(&top)?;
        // Refused before a dry run answers too, so a merge that would be refused is not offered.
        if self.checkpoints_of(delegator).is_none() {
            return Err(
                "the writer's session keeps no checkpoints (sessions.checkpoints), so a merge into \
                 it could not be undone and was not made"
                    .into(),
            );
        }
        let tip = crate::worktrees::git(
            &top,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{}^{{commit}}", writer.branch),
            ],
        )
        .map_err(|_| format!("the writer's branch {} is gone", writer.branch))?;
        let (repo, plan) = self.work_out_one(
            delegator,
            &top,
            top.display().to_string(),
            &writer.base,
            &tip,
        );
        let mut result = SessionMergeResult {
            merged: false,
            nothing_to_merge: None,
            repos: vec![repo],
            checkpoint: None,
            archived: false,
        };
        if blocks(&result.repos) {
            return Ok(result);
        }
        let Some(plan) = plan.filter(|_| !result.repos[0].changed.is_empty()) else {
            result.nothing_to_merge = Some(
                "the writer's branch changed no file its delegator does not already have".into(),
            );
            return Ok(result);
        };
        if dry_run {
            return Ok(result);
        }
        let Some(checkpoint) = self.write_merges(
            delegator,
            &session,
            std::slice::from_ref(&plan),
            &format!("Merge of writer {}", writer.task),
        )?
        else {
            result.nothing_to_merge =
                Some("the delegator already has every file the writer's branch changed".into());
            result.repos[0].changed.clear();
            return Ok(result);
        };
        result.checkpoint = Some(checkpoint.number);
        result.merged = true;
        let files = &result.repos[0].changed;
        session.notify(SessionEvent::Notice {
            message: format!(
                "Merged writer {} (branch {}): {} files",
                writer.task,
                writer.branch,
                files.len()
            ),
        });
        session.report(&writer_report(&writer.task, &writer.branch, files));
        Ok(result)
    }

    /// One repository's merge of the commit `theirs` into the files at `top` now, three ways
    /// against `base`, worked out in memory as [`Self::work_out_merges`] does for a branch: what
    /// would change, what conflicts (a file standing in the way on disk included), which secret
    /// files would change and which submodules were skipped, reported as `named`, and the plan
    /// to write it when it merged cleanly. `label` names the temporary index.
    pub(super) fn work_out_one(
        &self,
        label: &str,
        top: &Path,
        named: String,
        base: &str,
        theirs: &str,
    ) -> (MergeRepo, Option<Plan>) {
        let nonce = MERGES.fetch_add(1, Ordering::Relaxed);
        let index = self.paths.data_dir().join("sessions").join(format!(
            "{label}.merge-index-{}-{nonce}.tmp",
            std::process::id()
        ));
        let mut repo = MergeRepo {
            repo: named,
            changed: Vec::new(),
            conflicts: Vec::new(),
            skipped_secrets: Vec::new(),
            skipped_submodules: Vec::new(),
            error: None,
        };
        // The base and `theirs` are git commits, so this side is merged as git would commit
        // it (line endings converted back), then the merge's changes are made to the files as
        // they are on disk.
        let worked = merge::snapshot(top, &index).and_then(|ours| {
            let committed = merge::as_committed(top, &ours, &index)?;
            match merge::three_way(top, base, &committed.commit, theirs)? {
                Outcome::Clean {
                    tree,
                    changed,
                    submodules,
                } => {
                    let merged = checkpoints::commit_files(top, &tree)?;
                    let target = merge::onto_disk(&ours.files, &committed.files, &merged);
                    let tree = checkpoints::write_tree(top, &target, &index)?;
                    Ok((
                        ours,
                        Outcome::Clean {
                            tree,
                            changed,
                            submodules,
                        },
                    ))
                }
                conflicts => Ok((ours, conflicts)),
            }
        });
        let _ = std::fs::remove_file(&index);
        let mut plan = None;
        match worked {
            Ok((_, Outcome::Conflicts(files))) => repo.conflicts = files,
            Ok((
                ours,
                Outcome::Clean {
                    tree,
                    changed,
                    submodules,
                },
            )) => {
                repo.skipped_submodules = submodules;
                match merge::steps(top, &ours.files, &tree) {
                    Ok(steps) => repo.conflicts = steps.in_the_way,
                    Err(error) => repo.error = Some(error),
                }
                let (secrets, plain): (Vec<String>, Vec<String>) =
                    changed.into_iter().partition(|path| is_secret(path));
                repo.skipped_secrets = secrets;
                repo.changed = plain;
                plan = Some(Plan {
                    top: top.to_path_buf(),
                    ours: ours.files,
                    tree,
                });
            }
            Err(error) => repo.error = Some(error),
        }
        (repo, plan)
    }

    /// Writes worked-out merges into the files of the running session `id` as `session.merge`
    /// writes a branch's: under its checkpoint lock (no turn starts meanwhile), with no command
    /// of its agent running in the background, every repository checked against the disk, then
    /// a `merge` checkpoint titled `prompt`, then the writes, put back if one fails. `None` when
    /// the disk already has every change. Refused when the session keeps no checkpoints.
    pub(super) fn write_merges(
        &self,
        id: &str,
        session: &imperium_engine::Session,
        plans: &[Plan],
        prompt: &str,
    ) -> Result<Option<SessionCheckpoint>, String> {
        let checkpoints = self.checkpoints_of(id).ok_or(
            "the session keeps no checkpoints (sessions.checkpoints), so the change could not be \
             undone and was not made",
        )?;
        let tops: Vec<PathBuf> = plans.iter().map(|plan| plan.top.clone()).collect();
        let done = checkpoints.merge_files(
            &tops,
            prompt,
            || {
                background_idle(id, session)?;
                check_all(plans)
            },
            |checked| write_all(&checked),
        )?;
        Ok(done.map(|(checkpoint, ())| checkpoint))
    }

    /// The session a branch was branched from, if it is a branch (`session.merge` holds both to
    /// the steering gate).
    pub(crate) fn branch_source(&self, id: &str) -> Option<String> {
        self.placement(id)
            .branched_from
            .map(|origin| origin.session_id)
    }

    /// Whether a turn runs in the session: by its checkpoints when it keeps them, else by its
    /// status.
    pub(super) fn turn_running(&self, id: &str, session: &imperium_engine::Session) -> bool {
        match self.checkpoints_of(id) {
            Some(checkpoints) => checkpoints.turn_running(),
            None => matches!(session.status().0, SessionStatus::Working),
        }
    }

    /// Merges each repository the branch recorded a base for, in memory: what would change,
    /// what conflicts, which secret files would change, and the plan to write the clean ones.
    /// A repository that could not be merged carries its error. The plans are only usable when
    /// every repository is clean.
    fn work_out_merges(
        &self,
        branch: &str,
        branch_placement: &Placement,
        source_placement: &Placement,
        bases: &[BranchBase],
    ) -> (Vec<MergeRepo>, Vec<Plan>) {
        let mut repos = Vec::new();
        let mut plans = Vec::new();
        let nonce = MERGES.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        for (k, base) in bases.iter().enumerate() {
            let index = self
                .paths
                .data_dir()
                .join("sessions")
                .join(format!("{branch}.merge-index-{pid}-{nonce}-{k}.tmp"));
            let source_dir = source_placement
                .worktrees
                .iter()
                .find(|tree| tree.folder == base.folder)
                .map_or(base.folder.as_str(), |tree| tree.path.as_str());
            let branch_dir = branch_placement
                .worktrees
                .iter()
                .find(|tree| tree.folder == base.folder)
                .map(|tree| tree.path.as_str());
            let named = safe_git::toplevel(Path::new(source_dir))
                .map_or_else(|| source_dir.to_string(), |top| top.display().to_string());
            let mut repo = MergeRepo {
                repo: named,
                changed: Vec::new(),
                conflicts: Vec::new(),
                skipped_secrets: Vec::new(),
                skipped_submodules: Vec::new(),
                error: None,
            };
            match merge_one(base, source_dir, branch_dir, &index) {
                Ok((top, ours, outcome)) => match outcome {
                    Outcome::Conflicts(files) => repo.conflicts = files,
                    Outcome::Clean {
                        tree,
                        changed,
                        submodules,
                    } => {
                        repo.skipped_submodules = submodules;
                        // A path where something the source's files do not have stands on
                        // disk (an ignored file) is a conflict: it is never written over.
                        match merge::steps(&top, &ours, &tree) {
                            Ok(steps) => repo.conflicts = steps.in_the_way,
                            Err(error) => repo.error = Some(error),
                        }
                        let (secrets, plain): (Vec<String>, Vec<String>) =
                            changed.into_iter().partition(|path| is_secret(path));
                        repo.skipped_secrets = secrets;
                        repo.changed = plain;
                        plans.push(Plan { top, ours, tree });
                    }
                },
                Err(error) => repo.error = Some(error),
            }
            let _ = std::fs::remove_file(&index);
            repos.push(repo);
        }
        (repos, plans)
    }

    /// Deletes the branch point refs a deleted session kept, in every repository its record,
    /// its worktrees, and the `recorded` meta file name.
    pub(super) fn forget_branch_base(
        &self,
        id: &str,
        placement: &Placement,
        recorded: &[BranchBase],
    ) {
        let mut tops: Vec<PathBuf> = recorded
            .iter()
            .chain(&placement.branch_base)
            .map(|base| PathBuf::from(&base.repo))
            .collect();
        tops.extend(
            placement
                .worktrees
                .iter()
                .filter_map(|tree| safe_git::toplevel(Path::new(&tree.path))),
        );
        tops.sort();
        tops.dedup();
        for top in tops {
            merge::forget_base(&top, id);
        }
    }
}

/// Refuses while a command the source's agent started in the background still runs: it could
/// write the files the merge writes.
pub(super) fn background_idle(
    source: &str,
    session: &imperium_engine::Session,
) -> Result<(), String> {
    match session.workspace().processes().running() {
        0 => Ok(()),
        running => {
            let (verb, them) = if running == 1 {
                ("is", "it")
            } else {
                ("are", "them")
            };
            Err(format!(
                "{running} command{} the agent started in the background {verb} still running in \
                 session {source}; wait for {them} to finish or stop {them} first",
                if running == 1 { "" } else { "s" },
            ))
        }
    }
}

/// Whether any repository's merge keeps the whole merge from being written: a conflict (or a
/// file in the way), a secret file that would change, or an error.
pub(super) fn blocks(repos: &[MergeRepo]) -> bool {
    repos.iter().any(|repo| {
        !repo.conflicts.is_empty() || !repo.skipped_secrets.is_empty() || repo.error.is_some()
    })
}

/// Checks every repository's merge against the disk before any is written, so the merge is all
/// or nothing. `None` when no repository has anything to write.
fn check_all(plans: &[Plan]) -> Result<Option<Vec<Checked>>, String> {
    let mut checked = Vec::new();
    for plan in plans {
        let repo = merge::check(&plan.top, &plan.ours, &plan.tree)
            .map_err(|error| format!("{}: {error}", plan.top.display()))?;
        checked.push(repo);
    }
    Ok((!checked.iter().all(Checked::is_empty)).then_some(checked))
}

/// Writes every checked repository's merge; an error names what could not be written.
fn write_all(checked: &[Checked]) -> Result<(), String> {
    let errors: Vec<String> = checked
        .iter()
        .filter_map(|repo| merge::write(repo).err())
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// A result for a branch with nothing to merge.
fn nothing(reason: &str) -> SessionMergeResult {
    SessionMergeResult {
        merged: false,
        nothing_to_merge: Some(reason.to_string()),
        repos: Vec::new(),
        checkpoint: None,
        archived: false,
    }
}

/// Refuses while any worktree the merge reads from the branch (one per recorded branch point)
/// has uncommitted changes (tracked edits, staged changes, or untracked files that are not
/// ignored), naming them: the merge takes the branch's committed state, and work left
/// uncommitted would silently be left out.
fn refuse_uncommitted(branch: &Placement) -> Result<(), String> {
    let mut dirty = Vec::new();
    let trees = branch.branch_base.iter().filter_map(|base| {
        branch
            .worktrees
            .iter()
            .find(|tree| tree.folder == base.folder)
    });
    for tree in trees {
        let Some(top) = safe_git::toplevel(Path::new(&tree.path)) else {
            continue;
        };
        let files = merge::uncommitted(&top)?;
        if !files.is_empty() {
            dirty.push(format!("in {}: {}", top.display(), files.join(", ")));
        }
    }
    if dirty.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the branch has uncommitted changes ({}); commit them in the branch first, since \
             only its committed state is merged",
            dirty.join("; ")
        ))
    }
}

/// Snapshots the source's files and merges them with the branch's committed state against the
/// branch point.
fn merge_one(
    base: &BranchBase,
    source_dir: &str,
    branch_dir: Option<&str>,
    index: &Path,
) -> Result<(PathBuf, Files, Outcome), String> {
    let branch_dir = branch_dir.ok_or("the branch has no worktree for this folder")?;
    let source_top = safe_git::toplevel(Path::new(source_dir))
        .ok_or_else(|| format!("{source_dir} is not in a git repository on this machine"))?;
    let branch_top = safe_git::toplevel(Path::new(branch_dir))
        .ok_or_else(|| format!("{branch_dir} is not in a git repository on this machine"))?;
    if source_top == branch_top {
        return Err("the branch and its source work in the same folder".into());
    }
    merge::require_git(&source_top)?;
    let ours = merge::snapshot(&source_top, index)?;
    // The branch's committed state, never its working files (which must have nothing
    // uncommitted, see `refuse_uncommitted`). Its commits are in the repository's shared object
    // store, so the merge run in the source's folder sees them.
    let theirs = safe_git::head(&branch_top)
        .ok_or_else(|| format!("the branch's worktree {branch_dir} has no commit"))?;
    let outcome = merge::three_way(&source_top, &base.commit, &ours.commit, &theirs)?;
    Ok((source_top, ours.files, outcome))
}

/// Whether the safety floor guards writing this repository file (`.env`, keys, a path in `.git`).
pub(super) fn is_secret(path: &str) -> bool {
    safety_floor(
        CallKind::Edit,
        &Target::Path {
            absolute: format!("/{path}"),
            relative: None,
        },
    )
}

/// What the branch's root agent last said (its latest turn's text), if anything.
fn last_reply(history: &[AgentEvent]) -> Option<String> {
    let mut said = String::new();
    let mut last = None;
    for event in history.iter().filter(|event| event.agent_id == ROOT_AGENT) {
        match &event.event {
            SessionEvent::TurnStarted { .. } => {
                if !said.trim().is_empty() {
                    last = Some(std::mem::take(&mut said));
                }
                said.clear();
            }
            SessionEvent::TextDelta { text } => said.push_str(text),
            _ => {}
        }
    }
    if !said.trim().is_empty() {
        last = Some(said);
    }
    last.map(|text| clip(text.trim(), REPLY_CHARS))
}

/// `text` cut to `limit` characters, with an ellipsis when it was cut.
fn clip(text: &str, limit: usize) -> String {
    let mut cut: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        cut.push_str("...");
    }
    cut
}

/// What a delegator's agent is told after the user merged a writer's branch into its files.
fn writer_report(task: &str, branch: &str, files: &[String]) -> String {
    let mut text = format!(
        "The user merged writer {task}'s branch {branch} into your files: {} file{} changed on \
         disk.",
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    );
    for file in files.iter().take(NAMED_FILES) {
        text.push_str(&format!("\n- {file}"));
    }
    if files.len() > NAMED_FILES {
        text.push_str(&format!("\n- and {} more", files.len() - NAMED_FILES));
    }
    text.push_str("\nRead a file again before you edit it.");
    text
}

/// What the source's agent is told: the branch, the files, the branch's last reply.
fn report(title: &str, files: &[&str], reply: Option<&str>) -> String {
    let mut text = format!(
        "The user merged the branch \"{}\" into this session's files: {} file{} changed on disk.",
        clip(title, 120),
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    );
    for file in files.iter().take(NAMED_FILES) {
        text.push_str(&format!("\n- {file}"));
    }
    if files.len() > NAMED_FILES {
        text.push_str(&format!("\n- and {} more", files.len() - NAMED_FILES));
    }
    text.push_str(
        "\nRead a file again before you edit it. The branch's conversation was not merged.",
    );
    match reply {
        Some(reply) => text.push_str(&format!("\nThe branch's last reply:\n{reply}")),
        None => text.push_str("\nThe branch has said nothing."),
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::{self, HashCache};

    /// A repository with `a.txt`, and the plan of a clean merge that rewrites it: the other side
    /// made `a.txt` say `theirs`, this side kept it.
    fn planned(dir: &tempfile::TempDir) -> Plan {
        let top = safe_git::plain(&dir.path().canonicalize().unwrap());
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(&top)
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(top.join("a.txt"), "base\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "init"]);
        let index = dir.path().join("index.tmp");
        let base = merge::snapshot(&top, &index).unwrap();
        std::fs::write(top.join("a.txt"), "theirs\n").unwrap();
        let theirs = merge::snapshot(&top, &index).unwrap();
        checkpoints::restore(&top, &base.files, &mut HashCache::default()).unwrap();
        let ours = merge::snapshot(&top, &index).unwrap();
        let Outcome::Clean { tree, .. } =
            merge::three_way(&top, &base.commit, &ours.commit, &theirs.commit).unwrap()
        else {
            panic!("a clean merge");
        };
        Plan {
            top,
            ours: ours.files,
            tree,
        }
    }

    #[test]
    fn every_repository_is_checked_before_any_is_written() {
        let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let plans = [planned(&one), planned(&two)];
        // The second repository's file changed after the merge was worked out.
        std::fs::write(plans[1].top.join("a.txt"), "edited meanwhile\n").unwrap();
        let refused = check_all(&plans).unwrap_err();
        assert!(refused.contains("a.txt"), "{refused}");
        for (plan, expected) in plans.iter().zip(["base\n", "edited meanwhile\n"]) {
            assert_eq!(
                std::fs::read_to_string(plan.top.join("a.txt")).unwrap(),
                expected,
                "nothing was written in either repository"
            );
        }

        // Both clean: both are written.
        std::fs::write(plans[1].top.join("a.txt"), "base\n").unwrap();
        let checked = check_all(&plans).unwrap().expect("something to write");
        write_all(&checked).unwrap();
        for plan in &plans {
            assert_eq!(
                std::fs::read_to_string(plan.top.join("a.txt")).unwrap(),
                "theirs\n"
            );
        }
    }

    #[test]
    fn the_report_names_files_and_clips_the_reply() {
        let files: Vec<String> = (0..45).map(|n| format!("f{n}.txt")).collect();
        let named: Vec<&str> = files.iter().map(String::as_str).collect();
        let text = report("Try B", &named, Some(&"x".repeat(10)));
        assert!(text.contains("45 files changed"), "{text}");
        assert!(
            text.contains("- f39.txt") && !text.contains("- f40.txt"),
            "{text}"
        );
        assert!(text.contains("- and 5 more"), "{text}");
        assert_eq!(
            clip(&"y".repeat(3000), REPLY_CHARS).chars().count(),
            REPLY_CHARS + 3
        );
        assert_eq!(clip("short", REPLY_CHARS), "short");
    }

    #[test]
    fn secrets_are_the_files_the_floor_guards() {
        assert!(is_secret(".env"));
        assert!(is_secret("config/server.pem"));
        assert!(!is_secret("src/main.rs"));
    }

    #[test]
    fn the_last_reply_is_the_latest_turns_text() {
        let event = |event: SessionEvent| AgentEvent {
            agent_id: ROOT_AGENT.to_string(),
            event,
        };
        let history = vec![
            event(SessionEvent::TurnStarted {
                text: "one".into(),
                attachments: Vec::new(),
            }),
            event(SessionEvent::TextDelta {
                text: "first".into(),
            }),
            event(SessionEvent::TurnStarted {
                text: "two".into(),
                attachments: Vec::new(),
            }),
            event(SessionEvent::TextDelta { text: "sec".into() }),
            event(SessionEvent::TextDelta { text: "ond".into() }),
        ];
        assert_eq!(last_reply(&history).as_deref(), Some("second"));
        assert_eq!(last_reply(&[]), None);
    }
}
