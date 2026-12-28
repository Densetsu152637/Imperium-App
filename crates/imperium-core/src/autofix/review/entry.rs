//! What the ledger keeps about one pull request.

use std::path::PathBuf;

pub(super) use imperium_api::time::unix_secs as now_secs;
use serde::{Deserialize, Serialize};

/// The newest id seen of each kind of comment. The three kinds have ids of their own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Cursor {
    pub reviews: u64,
    pub review_comments: u64,
    pub issue_comments: u64,
}

/// What the daemon keeps about one pull request's wakes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    /// As it was bound (`owner/name`).
    pub repo: String,
    pub number: u64,
    /// The session's auto-fix switch is on.
    pub active: bool,
    /// The session that owns the pull request, which a wake goes to while it lives.
    pub owner: Option<String>,
    /// The folder the owner worked in, where a replacement session's worktree is made from.
    pub project: PathBuf,
    /// The cursors hold the comments that were there when the switch went on.
    pub baselined: bool,
    pub cursor: Cursor,
    /// Wakes (of any trigger) since the last push the user accepted.
    pub attempts: u32,
    /// A session handled text written by others and the user has not acknowledged it.
    pub untrusted_handled: bool,
    /// Comments from people without write access, since the user last acknowledged.
    pub ignored: u32,
    /// The head commit whose failing checks were last taken by a wake or by Fix CI.
    #[serde(default)]
    pub ci_sha: Option<String>,
    /// The head commit whose merge conflict was last taken by a wake.
    #[serde(default)]
    pub conflict_sha: Option<String>,
    /// Ids of the replies the daemon posted; they never wake anything.
    #[serde(default)]
    pub replies: Vec<u64>,
    /// When the replies of the last hour were posted (seconds since the Unix epoch).
    #[serde(default)]
    pub reply_times: Vec<u64>,
}

impl Entry {
    /// Whether this is the entry of `repo#number` (repository names compare without case).
    pub(super) fn is(&self, repo: &str, number: u64) -> bool {
        self.number == number && self.repo.eq_ignore_ascii_case(repo)
    }

    /// Whether the entry still holds something: the switch, the card's notices, the failing
    /// commit handled last (until a push the user accepts), or the replies that count toward
    /// the hourly cap.
    pub(super) fn keeps(&self) -> bool {
        self.active
            || self.untrusted_handled
            || self.ignored > 0
            || self.ci_sha.is_some()
            || self
                .reply_times
                .iter()
                .any(|at| now_secs().saturating_sub(*at) < 3600)
    }

    /// A new, inactive entry.
    pub(super) fn new(repo: &str, number: u64, project: PathBuf) -> Self {
        Entry {
            repo: repo.to_string(),
            number,
            active: false,
            owner: None,
            project,
            baselined: false,
            cursor: Cursor::default(),
            attempts: 0,
            untrusted_handled: false,
            ignored: 0,
            ci_sha: None,
            conflict_sha: None,
            replies: Vec::new(),
            reply_times: Vec::new(),
        }
    }
}

/// A pull request: its repository in lower case, and its number.
pub(super) type Key = (String, u64);

/// The key of `repo#number`.
pub(super) fn key_of(repo: &str, number: u64) -> Key {
    (repo.to_ascii_lowercase(), number)
}
