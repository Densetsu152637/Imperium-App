use super::branching::{MergeRepo, SessionMergeResult};
use super::*;

// ---- The Worktrees pane ----
//
// All four methods are the user's own calls: they are answered only to a process of the user's
// own on the local socket (`-32005` to a token holder, a phone, an agent's command or a server
// connection), since they list, write and delete the user's files.

method!(
    /// `worktrees.list`: every git worktree of the repositories the daemon's environments use, each
    /// tagged with what made it: a session, a writer subagent, or nothing the daemon recorded
    /// (`external`, such as one the user made with `git worktree add`). Each carries its branch, the
    /// commit it started from, how far ahead of and behind its base it is, whether it has
    /// uncommitted changes, and the disk it takes (a walk that never follows links and stops after
    /// 200,000 entries, reused for five minutes, the figure `worktrees.max_disk_gb` counts).
    pub WorktreesList("worktrees.list"): WorktreesListParams => WorktreesListResult
);

wire_default!(
    pub struct WorktreesListParams {
        /// Only the repositories this environment's local folders are in; every environment's when
        /// absent.
        #[serde(default)]
        #[ts(optional)]
        pub environment_id: Option<String>,
    }
);

wire!(
    pub struct WorktreesListResult {
        /// By repository, the main checkout first.
        pub worktrees: Vec<WorktreeInfo>,
    }
);

wire!(
    /// One git worktree.
    pub struct WorktreeInfo {
        /// The worktree's folder.
        pub path: String,
        /// The repository's main checkout, which the worktrees of one repository share.
        pub repo: String,
        /// The branch checked out; absent when HEAD is detached.
        #[serde(default)]
        #[ts(optional)]
        pub branch: Option<String>,
        /// The commit it started from (what the daemon recorded, else the merge base with the
        /// repository's own HEAD).
        #[serde(default)]
        #[ts(optional)]
        pub base: Option<String>,
        /// Commits on the worktree's branch that its base line (`worktrees.base`) lacks; 0 when git
        /// could not count them (and `worktrees.remove` then wants `force`).
        pub ahead: u32,
        /// Commits on the base line that the worktree's branch lacks. `worktrees.sync` writes the
        /// files uncommitted and does not move HEAD, so it does not change this.
        pub behind: u32,
        /// Whether it has uncommitted changes or untracked files.
        pub dirty: bool,
        /// Bytes under the folder, not following links; 0 for the main checkout.
        #[ts(type = "number")]
        pub bytes: u64,
        /// Whether the walk stopped at its entry limit, so `bytes` is a lower bound.
        pub bytes_capped: bool,
        /// Whether this is the repository's main checkout, which is never removed.
        pub main: bool,
        /// What made it: the first session or writer that recorded it, when more than one did
        /// (removing it drops it from every one's record).
        pub owner: WorktreeOwner,
        /// The environment the owner works in, or one of the environments whose folders are in the
        /// repository.
        #[serde(default)]
        #[ts(optional)]
        pub environment_id: Option<String>,
    }
);

wire!(
    /// What made a worktree.
    pub struct WorktreeOwner {
        /// `session`: a session was started on it; `writer`: a writer subagent works or worked in
        /// it for `session_id`; `external`: nothing the daemon recorded made it.
        #[ts(type = "\"session\" | \"writer\" | \"external\"")]
        pub kind: String,
        /// The session (for a writer, its delegator).
        #[serde(default)]
        #[ts(optional)]
        pub session_id: Option<String>,
        /// The writer's task id.
        #[serde(default)]
        #[ts(optional)]
        pub task_id: Option<String>,
    }
);

method!(
    /// `worktrees.remove`: removes a linked worktree and keeps its branch (the way `session.delete`
    /// with `remove_worktrees` does), dropping it from every record that names it. Refuses the main
    /// checkout, a worktree a running session works in, a writer's worktree while its delegator runs
    /// a turn or a writer (even with `force`), and, without `force`, a writer's worktree of a
    /// running session and one with uncommitted changes, commits its base lacks, or commits git could
    /// not count.
    pub WorktreesRemove("worktrees.remove"): WorktreesRemoveParams => WorktreesRemoveResult
);

wire!(
    pub struct WorktreesRemoveParams {
        /// The worktree's folder, as `worktrees.list` gave it.
        pub path: String,
        /// Remove it although it holds uncommitted changes or unmerged commits.
        #[serde(default)]
        pub force: bool,
    }
);

wire!(
    pub struct WorktreesRemoveResult {
        /// The folder removed.
        pub path: String,
        /// The branch it was on, which stays.
        #[serde(default)]
        #[ts(optional)]
        pub branch: Option<String>,
    }
);

method!(
    /// `worktrees.merge`: merges a worktree's branch into where its owner works. A branch session's
    /// worktree goes through `session.merge`; a writer's branch is merged three ways into its
    /// delegator's files (the writer's start commit as base, the branch's tip as theirs) the way
    /// `session.merge` writes: nothing written on any conflict, file in the way or secret file, and,
    /// under the delegator's checkpoint lock, a checkpoint first and every write put back if one
    /// fails. Refused while a turn or a background command runs in the delegator, and for a
    /// worktree with uncommitted changes (only committed work is merged; a writer's with a
    /// checked-out submodule too). A worktree
    /// nothing recorded cannot be merged here. With `worktrees.cleanup = "on-merge"` the merged
    /// worktree is removed afterwards when nothing works in it.
    pub WorktreesMerge("worktrees.merge"): WorktreesMergeParams => WorktreesMergeResult
);

wire!(
    pub struct WorktreesMergeParams {
        pub path: String,
        /// Only report what would happen; nothing is written.
        #[serde(default)]
        pub dry_run: bool,
        /// For a branch session's worktree: archive the branch after a clean merge.
        #[serde(default)]
        pub archive_branch: bool,
    }
);

wire!(
    pub struct WorktreesMergeResult {
        /// What the merge did or would do, as `session.merge` reports it.
        pub merge: SessionMergeResult,
        /// The session whose files the merge changed.
        #[serde(default)]
        #[ts(optional)]
        pub into_session: Option<String>,
        /// Whether the merged worktree was removed (`worktrees.cleanup = "on-merge"`).
        #[serde(default)]
        pub removed: bool,
    }
);

method!(
    /// `worktrees.sync`: brings the commits the worktree's base line gained since it started into a
    /// session's worktree, three ways (the merge base as base, the worktree's files as ours, the base
    /// line's tip as theirs), the way `session.merge` writes. The files are written uncommitted and
    /// HEAD does not move, so `behind` stays until the user commits; on any conflict, file in the way
    /// or secret file nothing is written and they are reported. Refused while the worktree has
    /// uncommitted changes, for a writer's worktree, while any session working in the folder runs a
    /// turn or a background command, and for a session that is not running or keeps no
    /// checkpoints.
    pub WorktreesSync("worktrees.sync"): WorktreesSyncParams => WorktreesSyncResult
);

wire!(
    pub struct WorktreesSyncParams {
        pub path: String,
        /// Only report what would happen; nothing is written.
        #[serde(default)]
        pub dry_run: bool,
    }
);

wire!(
    pub struct WorktreesSyncResult {
        /// Whether the worktree's files were changed (never for a dry run or a refusal).
        pub synced: bool,
        /// Why there is nothing to bring in.
        #[serde(default)]
        #[ts(optional)]
        pub nothing_to_sync: Option<String>,
        /// The repository's outcome: files written (or that a dry run would write), conflicts.
        #[serde(default)]
        pub repos: Vec<MergeRepo>,
    }
);

method!(
    /// `worktrees.location`: where new worktrees go when an environment sets no folder of its own
    /// (`[worktrees]`, with the deprecated `sessions.worktree_dir` read as before while
    /// `worktrees.location` is `in-repo`), and that deprecated key: its folder, the layer that sets
    /// it, whether it is still in effect. With `move_legacy`, it is moved into `[worktrees]` in the
    /// user's `config.toml`: while in effect it becomes `worktrees.location = "custom"` with
    /// `worktrees.custom_path = "<dir>/{repo}/{branch}"`, so worktrees keep going to the same
    /// folders, and the old key is removed; when a set `worktrees.location` supersedes it, it is only
    /// removed. Only the user file is written: a value from an environment variable or the app
    /// settings file is refused (`legacy.refused` says where to change it), as is a move whose
    /// `[worktrees]` keys another layer overrides. Nothing is moved on load. The user's own call,
    /// like the Worktrees pane's other methods.
    pub WorktreesLocation("worktrees.location"): WorktreesLocationParams => WorktreesLocationResult
);

wire_default!(
    pub struct WorktreesLocationParams {
        /// Move `sessions.worktree_dir` into `[worktrees]`; without it nothing is written.
        #[serde(default)]
        pub move_legacy: bool,
    }
);

wire_default!(
    pub struct WorktreesLocationResult {
        /// The place in effect (after any move): `in-repo`, `data`, `sibling` or `custom`.
        #[ts(type = "\"in-repo\" | \"data\" | \"sibling\" | \"custom\"")]
        pub location: String,
        /// Where a worktree goes, as a path with `<repo>`, `<branch>` (and for a template
        /// `{session}`, `{task}`) left to fill in, such as `<repo>/.worktrees/<branch>` or
        /// `D:\Worktrees/{repo}/{branch}`.
        pub path: String,
        /// The deprecated `sessions.worktree_dir`, when a layer sets it (after a move, absent).
        #[serde(default)]
        #[ts(optional)]
        pub legacy: Option<LegacyWorktreeDir>,
        /// Whether the user file was rewritten.
        pub moved: bool,
    }
);

wire_default!(
    /// The deprecated `sessions.worktree_dir`.
    pub struct LegacyWorktreeDir {
        /// The folder as set.
        pub dir: String,
        /// The layer that sets it.
        #[ts(type = "\"user\" | \"app\" | \"project\" | \"env\"")]
        pub source: String,
        /// Whether it decides where worktrees go today (valid, and `worktrees.location` is
        /// `in-repo`); otherwise a chosen location supersedes it, or it is ignored as invalid.
        pub in_effect: bool,
        /// The `worktrees.custom_path` it becomes when it is in effect.
        #[serde(default)]
        #[ts(optional)]
        pub custom_path: Option<String>,
        /// Why it cannot be moved from here; absent when it can.
        #[serde(default)]
        #[ts(optional)]
        pub refused: Option<String>,
    }
);
