//! `session.move`: moving a session from one project (environment) to another.

use super::*;

/// The `environment_id` a session the user moved out of every project is listed with
/// (`SessionSummary.environment_id`). No environment has this id, so a client shows such a session
/// under "Unsorted".
pub const UNSORTED_ENVIRONMENT: &str = "unsorted";

method!(
    /// `session.move`: moves a session to another environment, or out of all of them. The session
    /// keeps its conversation, title, model and pin; it takes the target's folders, permission rules,
    /// path grants, isolation tier and limits, as a session started there would. What was granted to it
    /// before the move (calls allowed for the rest of the session, a caller key) does not come along.
    ///
    /// It is the user's own call: only a process of the user's own on the local socket may make it
    /// (`-32005` for a paired device, a client over loopback TCP, a process an agent ran, and for
    /// everyone on a server).
    ///
    /// Refused (`-32602`, with the reason) while a turn, a subagent, a queued message, a background
    /// command or a terminal of the session is active, while it waits for an answer, and while it
    /// watches a pull request: nothing is stopped for a move. Also refused for an environment's
    /// persistent agent, for an archived session, and for a session on a git worktree of a repository
    /// no folder of the target is in.
    ///
    /// When the target allows more than the session could do before, nothing is moved unless
    /// `accepted` holds every line of `widens`: the first answer says what changes (`moved: false`),
    /// and the client asks the user and calls again with the lines the user saw.
    pub SessionMove("session.move"): SessionMoveParams => SessionMoveResult
);

wire_default!(
    pub struct SessionMoveParams {
        pub session_id: String,
        /// The environment to move to; `null` moves the session out of every environment, where it
        /// keeps its folders under the user's own rules alone.
        #[serde(default)]
        pub environment_id: Option<String>,
        /// The lines of `SessionMoveResult.widens` the user agreed to.
        #[serde(default)]
        pub accepted: Vec<String>,
    }
);

wire_default!(
    pub struct SessionMoveResult {
        /// Whether the session was moved. False: `widens` holds a line `accepted` did not, and nothing
        /// changed.
        pub moved: bool,
        /// What the session may do in the target that it could not before, one sentence each; empty
        /// when the target allows no more.
        pub widens: Vec<String>,
    }
);
