//! The request queue of a session: every request of the user's messages, kept until settled.

use super::*;

wire!(
    /// One request of the user's, in the user's own words.
    pub struct SessionRequest {
        /// `r1`, `r2`, ...; unique in its session.
        pub id: String,
        #[ts(type = "\"new\" | \"active\" | \"waiting\" | \"done\" | \"dropped\"")]
        pub state: String,
        /// The exact words; a list point begins with the heading above it.
        pub words: String,
        /// The text around the list the point came from.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub context: Option<String>,
        /// The next step (`active`), the reason (`waiting`) or the result (`done`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub note: Option<String>,
        #[ts(type = "number")]
        pub created_ms: u64,
        #[ts(type = "number")]
        pub updated_ms: u64,
    }
);

wire!(
    pub struct SessionRequestListResult {
        pub session_id: String,
        pub items: Vec<SessionRequest>,
    }
);

wire!(
    /// The user's own change to a request.
    pub struct SessionRequestUpdateParams {
        pub session_id: String,
        #[ts(type = "\"add\" | \"edit\" | \"done\" | \"drop\" | \"reopen\"")]
        pub action: String,
        /// The request; not used by `add`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub id: Option<String>,
        /// The words, for `add` and `edit`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub words: Option<String>,
    }
);

/// Params of `session.requests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SessionRequestsParams {
    pub session_id: String,
}

method!(
    /// `session.requests`: the session's requests, oldest first.
    pub SessionRequests("session.requests"): SessionRequestsParams => SessionRequestListResult
);

method!(
    /// `session.request_update`: the user adds, edits, settles, drops or reopens a request.
    pub SessionRequestUpdate("session.request_update"): SessionRequestUpdateParams => SessionRequestListResult
);

/// Notification: a session's requests changed; params are [`SessionRequestListResult`].
pub const SESSION_REQUESTS_CHANGED: &str = "session.requests_changed";
