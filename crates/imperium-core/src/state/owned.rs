//! What an environment owns (the worktrees its sessions were given, and temporary folders), and
//! the cascade that removes them with the environment. The records are kept in
//! `environments-owned.json` in the data folder; a missing file means nothing is owned.

use super::*;
use crate::worktrees as trees;
use imperium_protocol::methods::{
    EnvironmentDeleteParams, EnvironmentDeletePreviewResult, OwnedItem, OwnedItemFate,
    OwnedItemKind, SessionWorktree, WorktreesRemoveParams,
};
use serde::{Deserialize, Serialize};

/// One owned worktree or temporary folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedRecord {
    pub environment_id: String,
    pub path: String,
    pub temp_folder: bool,
    /// The repository and branch of a worktree.
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub branch: String,
    /// The branch the worktree's one was made from; `None` when the repository was detached.
    #[serde(default)]
    pub base_branch: Option<String>,
    /// The commit it was made from.
    #[serde(default)]
    pub base: Option<String>,
}

static RECORDS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Why an item stays.
enum Hold {
    /// The caller may remove it anyway.
    Work(String),
    /// Nothing removes it.
    Never(String),
}

struct Planned {
    record: OwnedRecord,
    hold: Option<Hold>,
    ignored: bool,
    busy: Vec<String>,
}

fn git_lines(dir: &Path, args: &[&str]) -> Option<String> {
    trees::git(dir, args).ok()
}

impl DaemonState {
    fn owned_file(&self) -> PathBuf {
        self.data_dir().join("environments-owned.json")
    }

    /// The records of environment `environment_id`. A record whose folder is gone is skipped.
    pub fn owned_records(&self, environment_id: &str) -> Vec<OwnedRecord> {
        self.all_owned()
            .into_iter()
            .filter(|r| r.environment_id == environment_id && Path::new(&r.path).exists())
            .collect()
    }

    fn all_owned(&self) -> Vec<OwnedRecord> {
        std::fs::read(self.owned_file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Changes the saved records. A file that cannot be read is left alone, so nothing is saved
    /// over it.
    fn change_owned(&self, change: impl FnOnce(&mut Vec<OwnedRecord>)) {
        let _guard = RECORDS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = self.owned_file();
        let mut list: Vec<OwnedRecord> = match std::fs::read(&file) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(list) => list,
                Err(error) => {
                    tracing::warn!(%error, "could not read the owned-items record; left as it is");
                    return;
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                tracing::warn!(%error, "could not read the owned-items record; left as it is");
                return;
            }
        };
        let before = list.clone();
        change(&mut list);
        if list == before {
            return;
        }
        let tmp = file.with_extension("json.tmp");
        let written = serde_json::to_vec_pretty(&list)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(&tmp, bytes))
            .and_then(|()| std::fs::rename(&tmp, &file));
        if let Err(error) = written {
            tracing::warn!(%error, "could not save the owned-items record");
        }
    }

    /// Records an item as owned by its environment. A path already recorded keeps its first
    /// record.
    #[doc(hidden)]
    pub fn record_owned(&self, record: OwnedRecord) {
        self.change_owned(|list| {
            if !list.iter().any(|known| known.path == record.path) {
                list.push(record);
            }
        });
    }

    /// Records the worktrees a session of `environment_id` was started on.
    pub(crate) fn record_session_worktrees(
        &self,
        environment_id: &str,
        worktrees: &[SessionWorktree],
    ) {
        for tree in worktrees {
            let base_branch = git_lines(
                Path::new(&tree.repo),
                &["symbolic-ref", "--quiet", "--short", "HEAD"],
            )
            .filter(|name| !name.is_empty());
            self.record_owned(OwnedRecord {
                environment_id: environment_id.to_string(),
                path: tree.path.clone(),
                temp_folder: false,
                repo: tree.repo.clone(),
                branch: tree.branch.clone(),
                base_branch,
                base: tree.base.clone(),
            });
        }
    }

    /// Drops the records of folders that have been removed.
    pub(crate) fn prune_owned(&self) {
        self.change_owned(|list| list.retain(|r| Path::new(&r.path).exists()));
    }

    fn forget_owned(&self, path: &str) {
        self.change_owned(|list| list.retain(|r| r.path != path));
    }

    /// Whether removing `folder` would take the home folder or the data folder with it.
    fn floor(&self, folder: &str) -> bool {
        let folder = trees::normalised(Path::new(folder));
        imperium_policy::permissions::home_dir()
            .map(PathBuf::from)
            .into_iter()
            .chain([self.data_dir().to_path_buf()])
            .any(|kept| trees::within(&trees::normalised(&kept), &folder))
    }

    fn plan_owned(&self, environment_id: &str) -> Vec<Planned> {
        self.owned_records(environment_id)
            .into_iter()
            .map(|record| {
                let busy = self.running_in(&record.path);
                let path = Path::new(&record.path);
                let mut ignored = false;
                let hold = if self.floor(&record.path) {
                    Some(Hold::Never("it holds the home or data folder".into()))
                } else if std::fs::symlink_metadata(path)
                    .is_ok_and(|meta| meta.file_type().is_symlink())
                {
                    Some(Hold::Never("it is a link, which is never followed".into()))
                } else if record.temp_folder {
                    // Only an empty folder is removed: nothing here deletes a tree itself.
                    std::fs::read_dir(path)
                        .map_or(true, |mut entries| entries.next().is_some())
                        .then(|| Hold::Never("it holds files".into()))
                } else {
                    match trees::registered_root(Path::new(&record.repo), path) {
                        Err(error) => Some(Hold::Never(error)),
                        Ok(root) => {
                            let root = Path::new(&root);
                            ignored = git_lines(root, &["status", "--porcelain", "--ignored"])
                                .is_none_or(|out| out.lines().any(|l| l.starts_with("!!")));
                            Self::work_in(&record, root).map(Hold::Work)
                        }
                    }
                };
                Planned {
                    record,
                    hold,
                    ignored,
                    busy,
                }
            })
            .collect()
    }

    /// What would be lost with the worktree at `root`.
    fn work_in(record: &OwnedRecord, root: &Path) -> Option<String> {
        if trees::is_dirty(root) {
            return Some("it has uncommitted or untracked changes".into());
        }
        if trees::has_populated_submodule(root) {
            return Some("it has a populated submodule".into());
        }
        // The commits made since the branch left its base that no remote branch holds.
        let range = record
            .base
            .clone()
            .or_else(|| {
                let base = record.base_branch.as_deref()?;
                git_lines(root, &["merge-base", "HEAD", &format!("refs/heads/{base}")])
            })
            .map_or_else(|| "HEAD".into(), |base| format!("{base}..HEAD"));
        match git_lines(root, &["rev-list", "--count", &range, "--not", "--remotes"]) {
            Some(count) if count == "0" => None,
            _ => Some("it has commits on no remote branch".into()),
        }
    }

    /// The items deleting `environment_id` would remove and keep, given the paths to keep and to
    /// remove anyway.
    fn owned_items(plan: &[Planned], keep: &[String], force: &[String]) -> Vec<OwnedItem> {
        let mut items = Vec::new();
        for planned in plan {
            let record = &planned.record;
            let kept = if keep.contains(&record.path) {
                Some("kept by choice".to_string())
            } else {
                match &planned.hold {
                    Some(Hold::Never(why)) => Some(why.clone()),
                    Some(Hold::Work(why)) if !force.contains(&record.path) => Some(why.clone()),
                    _ => None,
                }
            };
            let removed = kept.is_none();
            items.push(OwnedItem {
                path: record.path.clone(),
                kind: if record.temp_folder {
                    OwnedItemKind::TempFolder
                } else {
                    OwnedItemKind::Worktree
                },
                fate: fate(removed),
                reason: kept,
                ignored_files: planned.ignored,
            });
            if record.temp_folder || record.branch.is_empty() {
                continue;
            }
            let why = if !removed {
                Some("its worktree stays".to_string())
            } else {
                unmerged(record)
            };
            items.push(OwnedItem {
                path: record.branch.clone(),
                kind: OwnedItemKind::Branch,
                fate: fate(why.is_none()),
                reason: why,
                ignored_files: false,
            });
        }
        items
    }

    /// `environments.delete_preview`.
    pub fn delete_preview(&self, environment_id: &str) -> EnvironmentDeletePreviewResult {
        let items = Self::owned_items(&self.plan_owned(environment_id), &[], &[]);
        let digest = digest(&items);
        EnvironmentDeletePreviewResult { items, digest }
    }

    /// Removes what `params.id` owns, before its record is deleted. Refused, with nothing
    /// removed, when a session works in an owned folder, the preview is stale, or an item holds
    /// work and neither `keep` nor `force` names it. A failed removal is an error too: the
    /// environment and the item's record stay.
    pub(crate) fn delete_owned(&self, params: &EnvironmentDeleteParams) -> Result<(), String> {
        let plan = self.plan_owned(&params.id);
        if let Some(planned) = plan.iter().find(|p| !p.busy.is_empty()) {
            return Err(format!(
                "session {} is working in {}; archive or delete it first",
                planned.busy[0], planned.record.path
            ));
        }
        if params
            .preview
            .as_ref()
            .is_some_and(|shown| *shown != digest(&Self::owned_items(&plan, &[], &[])))
        {
            return Err("what the environment owns has changed; look at the preview again".into());
        }
        for planned in &plan {
            let path = &planned.record.path;
            if params.keep.contains(path) || params.force.contains(path) {
                continue;
            }
            if let Some(Hold::Work(why)) = &planned.hold {
                return Err(format!(
                    "{path}: {why}; choose to keep it or remove it anyway"
                ));
            }
            if planned.hold.is_none() && planned.ignored && params.preview.is_none() {
                return Err(format!(
                    "{path}: it holds ignored files that would be deleted; delete from the preview"
                ));
            }
        }
        let failed = self.remove_owned(&plan, &params.keep, &params.force);
        if failed.is_empty() {
            // What was kept is out of the environment from now on.
            self.change_owned(|list| list.retain(|r| r.environment_id != params.id));
            Ok(())
        } else {
            Err(format!("could not remove: {}", failed.join("; ")))
        }
    }

    /// The automatic deletion of a temporary environment: removes what holds nothing, keeps and
    /// reports the rest, and asks nothing.
    pub(super) fn clean_owned(&self, environment_id: &str) {
        let plan = self.plan_owned(environment_id);
        let keep: Vec<String> = plan
            .iter()
            .filter(|p| p.ignored || p.hold.is_some() || !p.busy.is_empty())
            .map(|p| p.record.path.clone())
            .collect();
        for path in &keep {
            tracing::warn!(environment = %environment_id, %path, "kept a folder of a temporary environment");
        }
        for failure in self.remove_owned(&plan, &keep, &[]) {
            tracing::warn!(environment = %environment_id, %failure, "could not remove an owned folder");
        }
    }

    fn remove_owned(&self, plan: &[Planned], keep: &[String], force: &[String]) -> Vec<String> {
        let items = Self::owned_items(plan, keep, force);
        let removed = |path: &str, kind| {
            items
                .iter()
                .any(|i| i.path == path && i.kind == kind && i.fate == OwnedItemFate::Removed)
        };
        let mut failed = Vec::new();
        for planned in plan {
            let record = &planned.record;
            let path = record.path.as_str();
            let outcome = if record.temp_folder {
                if !removed(path, OwnedItemKind::TempFolder) {
                    continue;
                }
                std::fs::remove_dir(path).map_err(|error| error.to_string())
            } else {
                if !removed(path, OwnedItemKind::Worktree) {
                    continue;
                }
                // Forced only where the user said so: otherwise git refuses new changes itself.
                let forced = force.iter().any(|f| f == path);
                // Looked at again: a session or a change may have arrived since the plan.
                if !self.running_in(path).is_empty() {
                    Err("a session is working in it".to_string())
                } else if !forced && trees::is_dirty(Path::new(path)) {
                    Err("it has uncommitted or untracked changes".to_string())
                } else {
                    self.remove_worktree(&WorktreesRemoveParams {
                        path: path.to_string(),
                        force: true,
                    })
                    .map(|_| ())
                    .or_else(|_| {
                        trees::remove_one(Path::new(&record.repo), Path::new(path), forced)
                            .map(|_| ())
                    })
                }
            };
            if let Err(error) = outcome {
                failed.push(format!("{path}: {error}"));
                continue;
            }
            self.forget_owned(path);
            if !record.temp_folder && removed(&record.branch, OwnedItemKind::Branch) {
                // `-d` refuses an unmerged branch by itself; a refusal keeps the branch.
                if let Err(error) = trees::git(
                    Path::new(&record.repo),
                    &["branch", "-d", "--", &record.branch],
                ) {
                    tracing::warn!(branch = %record.branch, %error, "kept the branch");
                }
            }
        }
        failed
    }
}

fn fate(removed: bool) -> OwnedItemFate {
    if removed {
        OwnedItemFate::Removed
    } else {
        OwnedItemFate::Kept
    }
}

/// Why the branch of `record` must stay, when it must.
fn unmerged(record: &OwnedRecord) -> Option<String> {
    let Some(base) = &record.base_branch else {
        return Some("the repository had no base branch".into());
    };
    let merged = trees::git(
        Path::new(&record.repo),
        &[
            "merge-base",
            "--is-ancestor",
            &format!("refs/heads/{}", record.branch),
            &format!("refs/heads/{base}"),
        ],
    )
    .is_ok();
    (!merged).then(|| format!("it is not merged into {base}"))
}

fn digest(items: &[OwnedItem]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    serde_json::to_string(items)
        .unwrap_or_default()
        .hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}
