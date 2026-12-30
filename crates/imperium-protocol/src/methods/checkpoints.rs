use super::*;

// ---- Checkpoints and rewinding ----

wire!(
    /// A checkpoint of a session's files: one commit per git repository the session's folders are
    /// in, on a private ref (`refs/imperium/checkpoints/<session>/<number>`), taken without touching
    /// the repository's index, HEAD, or branches. It holds every file git would see (tracked and
    /// untracked), not ignored ones.
    pub struct SessionCheckpoint {
        /// 1 for the session's first checkpoint, counting up.
        pub number: u32,
        /// When it was taken, in Unix milliseconds.
        #[ts(type = "number")]
        pub at_unix_ms: u64,
        /// `turn`: the files before a root turn that changed them. `rewind`: the files just before
        /// a rewind, so the rewind can be undone by rewinding to it. `merge`: the files just before
        /// a branch was merged in (`session.merge`), likewise.
        #[ts(type = "\"turn\" | \"rewind\" | \"merge\"")]
        pub kind: String,
        /// For `turn`: the message the turn started with. For `merge`: the branch merged in.
        #[serde(default)]
        pub prompt: String,
        /// One commit per repository.
        pub repos: Vec<CheckpointRepo>,
        /// The conversation as it was can be rewound to (`turn` checkpoints).
        #[serde(default)]
        pub conversation: bool,
    }
);

wire!(
    /// One repository's commit in a checkpoint.
    pub struct CheckpointRepo {
        /// The top folder of the repository's working tree (a linked worktree's own folder).
        pub root: String,
        /// The checkpoint commit (its parent is HEAD as it was then).
        pub commit: String,
        /// The private ref that keeps it.
        pub reference: String,
    }
);

/// Notification sent to every client when a session records a checkpoint; the payload is
/// [`SessionCheckpointParams`].
pub const SESSION_CHECKPOINT: &str = "session.checkpoint";

wire!(
    pub struct SessionCheckpointParams {
        pub session_id: String,
        pub checkpoint: SessionCheckpoint,
    }
);

method!(
    /// `session.checkpoints`: a session's checkpoints, oldest first.
    pub SessionCheckpoints("session.checkpoints"): SessionCheckpointsParams => SessionCheckpointsResult
);

wire!(
    pub struct SessionCheckpointsParams {
        pub session_id: String,
    }
);

wire_default!(
    pub struct SessionCheckpointsResult {
        /// Whether the session records checkpoints: its folders are on this machine, at least one
        /// is in a git repository, and `sessions.checkpoints` is on.
        pub available: bool,
        /// Why not, when `available` is false.
        #[serde(default)]
        pub reason: Option<String>,
        pub checkpoints: Vec<SessionCheckpoint>,
    }
);

wire_copy!(
    /// What `session.rewind` puts back.
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum RewindMode {
        /// The files and the conversation.
        #[default]
        Both,
        /// Only the files; the conversation goes on as it is.
        Files,
        /// Only the conversation; the files stay as they are.
        Conversation,
    }
);

method!(
    /// `session.rewind`: puts a session back to a checkpoint. Files: every file git would see in
    /// the session's repositories is restored to the checkpoint (changed and deleted files written
    /// back, files added since removed); ignored files, the index, HEAD, and branches are left
    /// alone, and the files as they were are first recorded as a `rewind` checkpoint, so the rewind
    /// can be undone. Conversation: the session is forked at the checkpoint into a new session
    /// whose conversation ends just before that turn's message (returned, to edit and send again);
    /// the original session is kept as it is. Refused while a turn is running.
    pub SessionRewind("session.rewind"): SessionRewindParams => SessionRewindResult
);

wire!(
    pub struct SessionRewindParams {
        pub session_id: String,
        /// The checkpoint's number.
        pub checkpoint: u32,
        #[serde(default)]
        pub mode: RewindMode,
    }
);

wire_default!(
    pub struct SessionRewindResult {
        /// Files written back (changed or deleted since the checkpoint), absolute.
        pub restored: Vec<String>,
        /// Files removed (added since the checkpoint), absolute.
        pub removed: Vec<String>,
        /// The `rewind` checkpoint holding the files as they were before, when files were rewound.
        #[serde(default)]
        pub undo_checkpoint: Option<u32>,
        /// The new session holding the conversation up to the checkpoint, when the conversation
        /// was rewound.
        #[serde(default)]
        pub session_id: Option<String>,
        /// The message the rewound turn started with, to edit and send again.
        #[serde(default)]
        pub prompt: Option<String>,
    }
);
