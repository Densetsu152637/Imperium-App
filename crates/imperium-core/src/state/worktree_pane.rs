//! The Worktrees pane's methods (`worktrees.list`, `.remove`, `.merge`, `.sync`): every git
//! worktree of the repositories the daemon's environments use, whoever made it, and the actions
//! on them.
//!
//! What made a worktree comes from the daemon's own records: a session's meta file (and a
//! running session's placement) names the worktrees it was started on, and a writer subagent's
//! record (`<session>.writers.json`) the ones its writers work in. Git's own list of the
//! repository supplies the rest, which are `external` and never touched automatically.
//!
//! Merging goes through the engines that already exist: a branch session's worktree through
//! `session.merge` ([`DaemonState::merge_branch`]), a writer's branch three ways into its
//! delegator's files ([`DaemonState::merge_writer`]), and syncing a worktree with its base line
//! through the same three-way merge ([`crate::merge`]), written the way `session.merge` writes
//! (checked, under the session's checkpoint lock, put back if a write fails). Nothing is written
//! on a conflict.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use imperium_protocol::methods::{
    SESSION_UPDATED, SessionMergeParams, SessionWorktree, WorktreeInfo, WorktreeOwner,
    WorktreesListParams, WorktreesListResult, WorktreesMergeParams, WorktreesMergeResult,
    WorktreesRemoveParams, WorktreesRemoveResult, WorktreesSyncParams, WorktreesSyncResult,
};
use imperium_protocol::session::{AgentStatus, ROOT_AGENT, SessionEvent};

use super::merge::{background_idle, blocks};
use super::{DaemonState, same_path};
use crate::merge;
use crate::safe_git;
use crate::worktrees as trees;

/// A worktree a session or a writer recorded.
#[derive(Clone)]
struct Owned {
    /// The worktree's folder as recorded.
    path: String,
    owner: WorktreeOwner,
    environment_id: Option<String>,
    /// The repository the record names (a writer's is its delegator's checkout).
    repo: String,
    /// The commit it started from, when recorded.
    base: Option<String>,
}

/// One listed worktree, with what the actions need beyond what the list shows.
struct Row {
    info: WorktreeInfo,
    /// Every session and writer that recorded it (`info.owner` is the first), each with the
    /// folder as its record spells it (a session's `path`, a writer's `root`).
    owners: Vec<Owned>,
    /// The commit the worktree's base line is at now.
    tip: Option<String>,
    /// Whether git counted `ahead` and `behind` (a linked worktree whose counts are unknown is
    /// treated as holding work).
    counted: bool,
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn owner(kind: &str, session: Option<&str>, task: Option<&str>) -> WorktreeOwner {
    WorktreeOwner {
        kind: kind.to_string(),
        session_id: session.map(str::to_string),
        task_id: task.map(str::to_string),
    }
}

impl DaemonState {
    /// Every worktree a session or a writer recorded: running sessions' placements, the meta
    /// files of the rest (archived or not resumed yet), and the writers' records.
    fn recorded_worktrees(&self) -> Vec<Owned> {
        let mut found = Vec::new();
        let mut environment_of: HashMap<String, Option<String>> = HashMap::new();
        let placements: Vec<(String, super::Placement)> = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(id, placement)| (id.clone(), placement.clone()))
            .collect();
        for (id, placement) in placements {
            environment_of.insert(id.clone(), placement.environment_id.clone());
            for tree in placement.worktrees {
                found.push(Owned {
                    path: tree.path,
                    owner: owner("session", Some(id.as_str()), None),
                    environment_id: placement.environment_id.clone(),
                    repo: tree.repo,
                    base: tree.base,
                });
            }
        }
        let dir = self.paths.data_dir().join("sessions");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return found;
        };
        let names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        for name in &names {
            let Some(id) = name.strip_suffix(".meta.json") else {
                continue;
            };
            if environment_of.contains_key(id) {
                continue;
            }
            let Some(meta) = read_json(&dir.join(name)) else {
                continue;
            };
            let environment = meta["environment_id"].as_str().map(str::to_string);
            environment_of.insert(id.to_string(), environment.clone());
            let recorded: Vec<SessionWorktree> =
                serde_json::from_value(meta["worktrees"].clone()).unwrap_or_default();
            for tree in recorded {
                found.push(Owned {
                    path: tree.path,
                    owner: owner("session", Some(id), None),
                    environment_id: environment.clone(),
                    repo: tree.repo,
                    base: tree.base,
                });
            }
        }
        for name in &names {
            let Some(id) = name.strip_suffix(".writers.json") else {
                continue;
            };
            for writer in crate::writers::GitWriterTrees::listed(&self.journal_path(id)) {
                found.push(Owned {
                    path: writer.root,
                    owner: owner("writer", Some(id), Some(writer.task.as_str())),
                    environment_id: environment_of.get(id).cloned().flatten(),
                    repo: writer.repo,
                    base: Some(writer.base),
                });
            }
        }
        found
    }

    /// The repositories to list, as folders inside them, and the environment each belongs to.
    fn worktree_repositories(
        &self,
        environment: Option<&str>,
        recorded: &[Owned],
    ) -> (Vec<PathBuf>, HashMap<String, String>) {
        let mut tops = Vec::new();
        let mut environment_of = HashMap::new();
        for env in self.environments.list() {
            if env.runtime.is_remote() || environment.is_some_and(|wanted| wanted != env.id) {
                continue;
            }
            for folder in &env.folders {
                if let Some(top) = trees::repository(Path::new(folder)) {
                    environment_of
                        .entry(trees::normalised(&top))
                        .or_insert_with(|| env.id.clone());
                    tops.push(top);
                }
            }
        }
        if environment.is_none() {
            tops.extend(recorded.iter().map(|owned| PathBuf::from(&owned.repo)));
        }
        (tops, environment_of)
    }

    /// The worktrees of the repositories `environment` (or every environment) uses, by
    /// repository with the main checkout first. `sizes` measures the disk each takes (a walk).
    fn worktree_rows(&self, environment: Option<&str>, sizes: bool) -> Vec<Row> {
        let recorded = self.recorded_worktrees();
        let recorded_keys: Vec<String> = recorded
            .iter()
            .map(|owned| trees::normalised(Path::new(&owned.path)))
            .collect();
        let (tops, environment_of) = self.worktree_repositories(environment, &recorded);
        let base_setting = self.worktree_settings().worktrees.base;
        let mut tips: HashMap<String, Option<String>> = HashMap::new();
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        for top in tops {
            let Ok(listed) = trees::listed(&top) else {
                continue;
            };
            let Some(main) = listed.first() else {
                continue;
            };
            let main_path = main.path.clone();
            let main_key = trees::normalised(Path::new(&main_path));
            if !seen.insert(main_key.clone()) {
                continue;
            }
            for item in &listed {
                let key = trees::normalised(Path::new(&item.path));
                let owners: Vec<Owned> = recorded_keys
                    .iter()
                    .zip(&recorded)
                    .filter(|(known, _)| **known == key)
                    .map(|(_, owned)| owned.clone())
                    .collect();
                let owned = owners.first();
                let target_repo = owned.map_or(main_path.as_str(), |owned| owned.repo.as_str());
                let tip = tips
                    .entry(target_repo.to_string())
                    .or_insert_with(|| trees::base_tip(Path::new(target_repo), &base_setting))
                    .clone();
                let (counts, base) = match (&tip, &item.head) {
                    (Some(tip), Some(head)) if !item.main => {
                        let counts = trees::divergence(Path::new(&main_path), tip, head);
                        let base = owned
                            .and_then(|owned| owned.base.clone())
                            .or_else(|| trees::merge_base(Path::new(&main_path), tip, head));
                        (counts, base)
                    }
                    _ if item.main => (Some((0, 0)), None),
                    _ => (None, owned.and_then(|owned| owned.base.clone())),
                };
                let (ahead, behind) = counts.unwrap_or((0, 0));
                let (bytes, bytes_capped) = if sizes && !item.main {
                    trees::disk_use(Path::new(&item.path))
                } else {
                    (0, false)
                };
                let info = WorktreeInfo {
                    path: item.path.clone(),
                    repo: main_path.clone(),
                    branch: item.branch.clone(),
                    base,
                    ahead,
                    behind,
                    dirty: trees::is_dirty(Path::new(&item.path)),
                    bytes,
                    bytes_capped,
                    main: item.main,
                    owner: owned.map_or_else(
                        || owner("external", None, None),
                        |owned| owned.owner.clone(),
                    ),
                    environment_id: owned
                        .and_then(|owned| owned.environment_id.clone())
                        .or_else(|| environment_of.get(&main_key).cloned()),
                };
                rows.push(Row {
                    owners,
                    tip,
                    counted: counts.is_some(),
                    info,
                });
            }
        }
        rows.sort_by(|a, b| {
            (&a.info.repo, !a.info.main, &a.info.path).cmp(&(
                &b.info.repo,
                !b.info.main,
                &b.info.path,
            ))
        });
        rows
    }

    /// The listed worktree at `path`.
    fn find_worktree(&self, path: &str) -> Result<Row, String> {
        let wanted = trees::normalised(Path::new(path));
        self.worktree_rows(None, false)
            .into_iter()
            .find(|row| trees::normalised(Path::new(&row.info.path)) == wanted)
            .ok_or_else(|| {
                format!("{path} is not a worktree of a repository Imperium's environments use")
            })
    }

    /// `worktrees.list`.
    pub(crate) fn list_worktrees(
        &self,
        params: &WorktreesListParams,
    ) -> Result<WorktreesListResult, String> {
        let rows = self.worktree_rows(params.environment_id.as_deref(), true);
        Ok(WorktreesListResult {
            worktrees: rows.into_iter().map(|row| row.info).collect(),
        })
    }

    /// The running sessions whose folders are inside the worktree at `tree`.
    pub(super) fn running_in(&self, tree: &str) -> Vec<String> {
        let wanted = trees::normalised(Path::new(tree));
        let placements: Vec<(String, super::Placement)> = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(id, placement)| (id.clone(), placement.clone()))
            .collect();
        placements
            .into_iter()
            .filter(|(id, _)| self.session(id).is_some())
            .filter(|(_, placement)| {
                placement
                    .folders
                    .iter()
                    .chain(placement.worktrees.iter().map(|tree| &tree.path))
                    .any(|folder| trees::within(&trees::normalised(Path::new(folder)), &wanted))
            })
            .map(|(id, _)| id)
            .collect()
    }

    /// Whether the session `id` has a writer subagent at work (running, or paused for a steer):
    /// one whose task its writers' record names.
    fn writer_live(&self, id: &str, session: &imperium_engine::Session) -> bool {
        let tasks: HashSet<String> = crate::writers::GitWriterTrees::listed(&self.journal_path(id))
            .into_iter()
            .map(|writer| writer.task)
            .collect();
        !tasks.is_empty()
            && session.agents().iter().any(|agent| {
                agent.agent_id != ROOT_AGENT
                    && tasks.contains(&agent.agent_id)
                    && matches!(agent.status, AgentStatus::Running | AgentStatus::Paused)
            })
    }

    /// `worktrees.remove`.
    pub(crate) fn remove_worktree(
        &self,
        params: &WorktreesRemoveParams,
    ) -> Result<WorktreesRemoveResult, String> {
        let row = self.find_worktree(&params.path)?;
        let info = &row.info;
        if info.main {
            return Err(format!(
                "{} is the repository's main checkout, which is never removed",
                info.path
            ));
        }
        if let Some(id) = self.running_in(&info.path).first() {
            return Err(format!(
                "session {id} is working in this worktree; archive or delete it first"
            ));
        }
        // A writer's worktree: never while its delegator, or a writer of it, may be writing
        // there, even with force; otherwise kept for the life of the session unless forced.
        for writer in row
            .owners
            .iter()
            .filter(|owned| owned.owner.kind == "writer")
        {
            let delegator = writer.owner.session_id.as_deref().unwrap_or_default();
            let Some(session) = self.session(delegator) else {
                continue;
            };
            if self.turn_running(delegator, &session) || self.writer_live(delegator, &session) {
                return Err(format!(
                    "session {delegator}, whose writer worked in this worktree, is running a turn \
                     or a writer; wait for it to finish or stop it first (force does not remove \
                     it meanwhile)"
                ));
            }
            if !params.force {
                return Err(format!(
                    "a writer's worktree is kept for the life of its session ({delegator}); \
                     remove it anyway with force, or archive the session"
                ));
            }
        }
        if !params.force {
            if info.dirty {
                return Err(format!(
                    "{} has uncommitted changes; remove it anyway with force",
                    info.path
                ));
            }
            if !row.counted {
                return Err(format!(
                    "git could not count the commits of {} against its base line, so it may \
                     hold unmerged work; remove it anyway with force (its branch stays)",
                    info.path
                ));
            }
            if info.ahead > 0 {
                return Err(format!(
                    "{} has {} commit{} its base line lacks (unmerged); remove it anyway with \
                     force (its branch stays)",
                    info.path,
                    info.ahead,
                    if info.ahead == 1 { "" } else { "s" }
                ));
            }
        }
        trees::remove_one(Path::new(&info.repo), Path::new(&info.path), params.force)?;
        // Every record of it goes: each session's and each writer's.
        for owned in &row.owners {
            let Some(id) = owned.owner.session_id.as_deref() else {
                continue;
            };
            if owned.owner.kind == "writer" {
                crate::writers::GitWriterTrees::forget_tree(&self.journal_path(id), &owned.path);
            } else {
                self.drop_recorded(id, &owned.path);
            }
        }
        self.prune_owned();
        Ok(WorktreesRemoveResult {
            path: info.path.clone(),
            branch: info.branch.clone(),
        })
    }

    /// Forgets that session `session` was started on the worktree recorded as `recorded` (it
    /// was removed): in its placement, its archived summary and its meta file, so resuming it
    /// does not point at a folder that is gone. Under the working-folders lock, like the archive
    /// cleanup, so a meta file is never written over a session resumed meanwhile from a stale
    /// read; an archived session's clients are told.
    pub(super) fn drop_recorded(&self, session: &str, recorded: &str) {
        let workspaces = self
            .workspaces_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(placement) = self
            .placements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session)
        {
            placement
                .worktrees
                .retain(|tree| !same_path(&tree.path, recorded));
        }
        let archived = self.archived_map().get_mut(session).map(|summary| {
            summary
                .worktrees
                .retain(|tree| !same_path(&tree.path, recorded));
            summary.clone()
        });
        let _ = self.modify_meta(session, |meta| {
            let kept: Vec<SessionWorktree> = meta
                .get("worktrees")
                .cloned()
                .and_then(|trees| serde_json::from_value::<Vec<SessionWorktree>>(trees).ok())
                .unwrap_or_default()
                .into_iter()
                .filter(|tree| !same_path(&tree.path, recorded))
                .collect();
            meta.insert(
                "worktrees".into(),
                serde_json::to_value(&kept).unwrap_or(serde_json::Value::Null),
            );
        });
        drop(workspaces);
        if let Some(summary) = archived {
            self.announce(SESSION_UPDATED, &summary);
        }
    }

    /// `worktrees.merge`.
    pub(crate) fn merge_worktree(
        &self,
        params: &WorktreesMergeParams,
    ) -> Result<WorktreesMergeResult, String> {
        let row = self.find_worktree(&params.path)?;
        let info = &row.info;
        if info.main {
            return Err(format!(
                "{} is the repository's main checkout; merge branches into it with git",
                info.path
            ));
        }
        // A session that was started on it merges through its branch; else a writer's branch.
        let owner = row
            .owners
            .iter()
            .find(|owned| owned.owner.kind == "session")
            .or_else(|| row.owners.first());
        let session = owner
            .and_then(|owned| owned.owner.session_id.clone())
            .unwrap_or_default();
        match owner {
            Some(owned) if owned.owner.kind == "session" => {
                let placement = self.placement(&session);
                let Some(origin) = placement.branched_from else {
                    return Err(if self.session(&session).is_none() {
                        format!("session {session} is not running; unarchive it first")
                    } else {
                        format!(
                            "session {session} was not branched from another, so there is nothing \
                             to merge its worktree into; merge its branch with git or a pull \
                             request"
                        )
                    });
                };
                let merge = self.merge_branch(&SessionMergeParams {
                    session_id: session,
                    dry_run: params.dry_run,
                    archive_branch: params.archive_branch,
                })?;
                Ok(WorktreesMergeResult {
                    removed: !params.dry_run && merge.merged && !Path::new(&info.path).exists(),
                    merge,
                    into_session: Some(origin.session_id),
                })
            }
            Some(owned) if owned.owner.kind == "writer" => {
                let writer = WriterBranch {
                    task: owned.owner.task_id.clone().unwrap_or_default(),
                    branch: info
                        .branch
                        .clone()
                        .ok_or("the writer's worktree has no branch")?,
                    root: info.path.clone(),
                    repo: owned.repo.clone(),
                    base: owned
                        .base
                        .clone()
                        .ok_or("the writer's start commit is not recorded")?,
                };
                let merge = self.merge_writer(&session, &writer, params.dry_run)?;
                let removed = merge.merged && self.remove_merged_writer(&session, &row);
                Ok(WorktreesMergeResult {
                    merge,
                    into_session: Some(session),
                    removed,
                })
            }
            _ => Err(format!(
                "{} was not made by Imperium, so it cannot be merged here; merge its branch with \
                 git",
                info.path
            )),
        }
    }

    /// With `worktrees.cleanup = "on-merge"`, removes the merged writer's worktree (clean, and
    /// its branch is merged; the delegator has no turn running, so the writer is not either).
    fn remove_merged_writer(&self, session: &str, row: &Row) -> bool {
        if self.worktree_settings().worktrees.cleanup != imperium_config::WorktreeCleanup::OnMerge {
            return false;
        }
        if !self.running_in(&row.info.path).is_empty() {
            return false;
        }
        match trees::remove_one(Path::new(&row.info.repo), Path::new(&row.info.path), false) {
            Ok(_) => {
                for owned in &row.owners {
                    let Some(id) = owned.owner.session_id.as_deref() else {
                        continue;
                    };
                    if owned.owner.kind == "writer" {
                        crate::writers::GitWriterTrees::forget_tree(
                            &self.journal_path(id),
                            &owned.path,
                        );
                    } else {
                        self.drop_recorded(id, &owned.path);
                    }
                }
                true
            }
            Err(error) => {
                tracing::info!(%session, %error, "the merged writer's worktree was kept");
                false
            }
        }
    }

    /// `worktrees.sync`: the base line's new commits brought into the worktree of a session,
    /// three ways (merge base, the worktree's files, the base line's tip), written uncommitted.
    /// HEAD does not move, so `behind` stays until the user commits. Refused while the worktree
    /// has uncommitted changes (only committed work is merged), for a writer's worktree (its
    /// branch is merged into its delegator instead), for a session that is not running or keeps
    /// no checkpoints, and while any session working in the folder runs a turn or a background
    /// command.
    pub(crate) fn sync_worktree(
        &self,
        params: &WorktreesSyncParams,
    ) -> Result<WorktreesSyncResult, String> {
        let row = self.find_worktree(&params.path)?;
        let info = &row.info;
        if info.main {
            return Err(format!(
                "{} is the repository's main checkout; it is the base line",
                info.path
            ));
        }
        let owner = row
            .owners
            .iter()
            .find(|owned| owned.owner.kind == "session");
        let Some(id) = owner.and_then(|owned| owned.owner.session_id.as_deref()) else {
            return Err(if row.owners.is_empty() {
                format!(
                    "{} was not made by Imperium, so it is not brought up to date here; use git \
                     in that worktree",
                    info.path
                )
            } else {
                format!(
                    "{} is a writer's worktree; merge its branch into its delegator instead of \
                     bringing the base line into it",
                    info.path
                )
            });
        };
        let mut working = self.running_in(&info.path);
        if !working.iter().any(|other| other == id) && self.session(id).is_some() {
            working.push(id.to_string());
        }
        for other in &working {
            let Some(session) = self.session(other) else {
                continue;
            };
            if self.turn_running(other, &session) {
                return Err(format!(
                    "a turn is running in session {other}; wait for it to finish or stop it first"
                ));
            }
            background_idle(other, &session)?;
        }
        // Written under the session's checkpoint lock, with a checkpoint first and the writes put
        // back if one fails: a session that is not running has neither.
        let running = self.session(id).ok_or_else(|| {
            format!("session {id} is not running; resume it first to bring its worktree up to date")
        })?;
        if self.checkpoints_of(id).is_none() {
            return Err(format!(
                "session {id} keeps no checkpoints (sessions.checkpoints), so bringing the base \
                 line into its worktree could not be undone and was not done"
            ));
        }
        let top = safe_git::toplevel(Path::new(&info.path))
            .ok_or_else(|| format!("{} is not a git working tree on this machine", info.path))?;
        // Only a worktree whose work is committed is merged with its base line.
        let dirty = merge::uncommitted(&top)?;
        if !dirty.is_empty() {
            return Err(format!(
                "the worktree has uncommitted changes ({}); commit them first, since only a \
                 worktree whose work is committed is brought up to date",
                dirty.join(", ")
            ));
        }
        merge::require_git(&top)?;
        let tip = row
            .tip
            .clone()
            .ok_or("the worktree's base line has no commit to bring in")?;
        let head = safe_git::head(&top).ok_or("the worktree has no commit yet")?;
        let base = trees::merge_base(&top, &head, &tip)
            .ok_or("the worktree and its base line have no commit in common")?;
        let mut result = WorktreesSyncResult {
            synced: false,
            nothing_to_sync: None,
            repos: Vec::new(),
        };
        if base == tip {
            result.nothing_to_sync =
                Some("the worktree already has every commit of its base line".into());
            return Ok(result);
        }
        let (repo, plan) = self.work_out_one(id, &top, info.path.clone(), &base, &tip);
        result.repos.push(repo);
        if blocks(&result.repos) {
            return Ok(result);
        }
        let nothing = "the base line's new commits change no file the worktree does not already \
                       have";
        let Some(plan) = plan.filter(|_| !result.repos[0].changed.is_empty()) else {
            result.nothing_to_sync = Some(nothing.into());
            return Ok(result);
        };
        // The files the merge was worked out from must be HEAD's: an edit made since the
        // uncommitted check above would otherwise be merged.
        let edited = plan.uncommitted()?;
        if !edited.is_empty() {
            return Err(format!(
                "the worktree changed while the sync was worked out ({} not as committed); \
                 commit them first, since only a worktree whose work is committed is brought up \
                 to date",
                edited.join(", ")
            ));
        }
        if params.dry_run {
            return Ok(result);
        }
        // The session's worktree is part of its files: under its checkpoint lock, a checkpoint
        // first.
        let written = self
            .write_merges(
                id,
                &running,
                std::slice::from_ref(&plan),
                "Bring the base line's commits into the worktree",
            )?
            .is_some();
        if !written {
            result.nothing_to_sync = Some(nothing.into());
            result.repos[0].changed.clear();
            return Ok(result);
        }
        result.synced = true;
        let files = result.repos[0].changed.len();
        running.notify(SessionEvent::Notice {
            message: format!("Brought {files} files from the base line into the worktree"),
        });
        running.report(&format!(
            "The user brought the base line's new commits into the worktree {}: {files} \
             file{} changed on disk, uncommitted. Read a file again before you edit it.",
            info.path,
            if files == 1 { "" } else { "s" }
        ));
        Ok(result)
    }
}

/// A writer's branch to merge into its delegator's files.
pub(super) struct WriterBranch {
    pub(super) task: String,
    pub(super) branch: String,
    /// The writer's worktree.
    pub(super) root: String,
    /// The delegator's checkout the branch merges into.
    pub(super) repo: String,
    /// The commit the branch was made from.
    pub(super) base: String,
}
