use super::*;

// ---- Branching and comparison ----

/// `session.branch`: starts a new session whose conversation is a copy of the source's up to
/// an event (a message, a reply, or any event of the turn): the turn containing the event is kept
/// whole, unless the event is the user message that started it, in which case that turn is left
/// out and its text comes back as `prompt` to edit and send again. The root conversation is
/// copied; subagents are not carried past that point, and attachments are referenced, not
/// copied. The source is left as it is, and the branch records `branched_from`. Folders,
/// environment, and settings are the source's. With `worktree`, the branch gets a git worktree of
/// its own holding the files as they were at that point (from the source's checkpoint, else its
/// files now), so the source's working tree is never touched. The source may be running or
/// archived; the point's turn must have ended.
#[derive(Debug)]
pub struct SessionBranch;

impl Method for SessionBranch {
    const NAME: &'static str = "session.branch";
    type Params = SessionBranchParams;
    type Result = SessionBranchResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionBranchParams {
    pub session_id: String,
    /// The index of an event in the source's `session.subscribe` history; the session's current
    /// point when absent.
    #[serde(default)]
    #[ts(optional)]
    pub at: Option<u32>,
    /// The branch's title; by default the source's with " (branch)".
    #[serde(default)]
    #[ts(optional)]
    pub title: Option<String>,
    /// Give the branch its own git worktree, with the files as they were at that point.
    #[serde(default)]
    pub worktree: bool,
    /// Required to fork an imported session, refused otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub environment_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionBranchResult {
    /// The new session.
    pub session_id: String,
    /// When the branch point was a user message: its text, left out of the branch.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Whether the branch has a worktree of its own.
    #[serde(default)]
    pub worktree: bool,
}

/// `session.compare`: best-of-N. Branches the session at its current point once per model
/// (two to four), sends each the same message, and runs them in parallel (local models still
/// load through the memory residency controller). Each branch is an ordinary session with
/// `branched_from` and a shared `comparison_id`. Branches get a git worktree each when the
/// session's folders are in a git repository on this machine (`worktree` can force it on or
/// off), so they do not edit the same files. Refused while a turn is running.
#[derive(Debug)]
pub struct SessionCompare;

impl Method for SessionCompare {
    const NAME: &'static str = "session.compare";
    type Params = SessionCompareParams;
    type Result = SessionCompareResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionCompareParams {
    pub session_id: String,
    /// Sent to every branch.
    pub message: String,
    /// Two to four model specs (model table ids or `<endpoint>:<model>`).
    pub models: Vec<String>,
    /// Whether each branch gets its own worktree; by default whenever the folders allow it.
    #[serde(default)]
    #[ts(optional)]
    pub worktree: Option<bool>,
    /// A person typed the message in one of their own clients, so a leading `/<skill>` or
    /// `/<command>` in it is expanded in each branch, as for `session.send`'s `typed`; without it
    /// (the default) the message reaches every branch as written.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub typed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionCompareResult {
    pub comparison_id: String,
    pub branches: Vec<CompareBranch>,
}

/// One branch of a comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CompareBranch {
    pub session_id: String,
    pub model: String,
    /// Whether it has a git worktree of its own.
    #[serde(default)]
    pub worktree: bool,
}

/// `session.compare_pick`: keeps one branch of a comparison and archives the others (which
/// stops them; they stay in the archive and can be unarchived).
#[derive(Debug)]
pub struct SessionComparePick;

impl Method for SessionComparePick {
    const NAME: &'static str = "session.compare_pick";
    type Params = SessionComparePickParams;
    type Result = SessionComparePickResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionComparePickParams {
    pub comparison_id: String,
    /// The branch to keep.
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionComparePickResult {
    pub kept: String,
    /// The branches archived.
    pub archived: Vec<String>,
}

/// `session.merge`: applies a branch's committed changes (its worktree's HEAD) to the session it
/// was branched from, with a three-way merge against the files as they were at the branch point
/// (a branch with uncommitted changes is refused, naming them; the branch needs its own
/// worktree, `worktree: true` on `session.branch`, and a branch on its source's folders has
/// nothing to merge). Files only: the branch's conversation is not spliced into the source's, which is
/// told in a short note instead. Everything is merged in memory first, and nothing is written
/// when any file conflicts or a file the safety floor covers (`.env`, keys) would change; a
/// checkpoint of the source comes first, so `session.rewind` undoes a merge. Refused (a dry run
/// too) while either session runs a turn or the source runs a background command, when the
/// source keeps no checkpoints, for an archived source, and for a branch made before merging was
/// possible. In a session that reaches further than a plain one (the branch or its source) it is
/// the user's own call.
#[derive(Debug)]
pub struct SessionMerge;

impl Method for SessionMerge {
    const NAME: &'static str = "session.merge";
    type Params = SessionMergeParams;
    type Result = SessionMergeResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionMergeParams {
    /// The branch to merge into the session it was branched from.
    pub session_id: String,
    /// Only report what would happen; nothing is written, checkpointed or announced.
    #[serde(default)]
    pub dry_run: bool,
    /// Archive the branch after a clean merge.
    #[serde(default)]
    pub archive_branch: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionMergeResult {
    /// Whether the source's files were changed (never for a dry run or a refusal to merge).
    pub merged: bool,
    /// Why there is nothing to merge: the branch shares its source's folders, or changed no file
    /// the source does not already have.
    #[serde(default)]
    #[ts(optional)]
    pub nothing_to_merge: Option<String>,
    /// Each repository the two sessions share.
    #[serde(default)]
    pub repos: Vec<MergeRepo>,
    /// The checkpoint of the source taken before the merge (`session.rewind` to it undoes the
    /// merge); absent for a dry run or when nothing was written.
    #[serde(default)]
    #[ts(optional)]
    pub checkpoint: Option<u32>,
    /// Whether the branch was archived (`archive_branch`).
    #[serde(default)]
    pub archived: bool,
}

/// What a merge did, or would do, in one repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MergeRepo {
    /// The repository's working tree in the source session.
    pub repo: String,
    /// Files written (or that a dry run would write), relative to the repository.
    #[serde(default)]
    pub changed: Vec<String>,
    /// Files both sessions changed differently, or that the merge would write over a file git
    /// does not see in the source (an ignored file): nothing is written when there is any.
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// Files the safety floor covers that the branch changed: never merged, and they stop it.
    #[serde(default)]
    pub skipped_secrets: Vec<String>,
    /// Submodules whose pointer the merge would move: never moved, and listed so the user
    /// updates them by hand. They do not stop the merge.
    #[serde(default)]
    pub skipped_submodules: Vec<String>,
    /// Why this repository could not be merged.
    #[serde(default)]
    #[ts(optional)]
    pub error: Option<String>,
}
