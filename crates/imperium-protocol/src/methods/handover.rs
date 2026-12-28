//! Handing a conversation to another of the user's computers and back, and remote access through
//! the relay. Declarations only; a daemon that does not serve one answers method-not-found.

use super::*;

/// The most bytes of one `handover.put` or `handover.read` piece.
pub const HANDOVER_PIECE_BYTES: u64 = 4 * 1024 * 1024;

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum HandoverState {
        #[default]
        None,
        Receiving,
        Active,
        Frozen,
        Returned,
        Cancelled,
        Closed,
        /// A state a later version added.
        #[serde(other)]
        Unknown,
    }
);

wire_default!(
    /// `SessionSummary.away`: where a handed-over conversation is now.
    pub struct SessionAway {
        pub computer: String,
        #[serde(default)]
        pub state: HandoverState,
    }
);

wire_default!(
    /// What the user reads before a hand-over.
    pub struct HandoverPreview {
        /// The confirmation `handover.start` must carry.
        pub token: String,
        #[serde(default)]
        pub lines: Vec<String>,
        #[serde(default)]
        pub missing_tools: Vec<String>,
        #[serde(default)]
        pub missing_connectors: Vec<String>,
        /// Names only, never values.
        #[serde(default)]
        pub missing_secrets: Vec<String>,
        /// Whether project files go along; false for a far side without file support.
        #[serde(default)]
        pub files: bool,
        /// Files that stay behind, each with why.
        #[serde(default)]
        pub left_out: Vec<String>,
    }
);

wire_default!(
    /// The user's calls on the computer that owns the conversation.
    pub struct HandoverParams {
        pub session_id: String,
        /// The saved server to hand to (`imperium remote`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub remote: Option<String>,
        /// The project there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub model: Option<String>,
        /// The preview's token; `handover.start` refuses without it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub token: Option<String>,
        /// Ask for project files too; off unless asked.
        #[serde(default)]
        pub files: bool,
    }
);

wire_default!(
    pub struct HandoverStatusResult {
        /// This build cannot hand a session over, so the start is not offered.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(optional, as = "Option<bool>")]
        pub start_unavailable: bool,
        #[serde(default)]
        pub state: HandoverState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub computer: Option<String>,
        /// What did not come back, which the user may accept losing.
        #[serde(default)]
        pub unreturned: Vec<String>,
        /// A question waiting for the user, answered with `handover.decide`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub question: Option<String>,
    }
);

wire_default!(
    pub struct HandoverDecideParams {
        pub session_id: String,
        /// `keep` or `erase`; for files that came back, `files` (preview), `apply` or `apply_held`.
        /// Anything else is refused.
        pub choice: String,
    }
);

wire_default!(
    /// The calls between the two daemons about one conversation.
    pub struct HandoverPeerParams {
        pub session_id: String,
        #[ts(type = "number")]
        #[serde(default)]
        pub epoch: u64,
    }
);

wire_default!(
    pub struct HandoverHelloResult {
        pub computer: String,
        /// `handover.accept` is on there.
        pub accepts: bool,
        #[serde(default)]
        pub files: bool,
        #[serde(default)]
        pub environments: Vec<String>,
        #[serde(default)]
        pub models: Vec<String>,
    }
);

wire_default!(
    pub struct HandoverPutParams {
        pub session_id: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub epoch: u64,
        #[ts(type = "number")]
        pub offset: u64,
        /// Base64, at most `HANDOVER_PIECE_BYTES` before encoding.
        pub data: String,
        #[serde(default)]
        pub last: bool,
        /// The piece is of the project files' bundle, not of the conversation. Sent only to a far
        /// side whose `hello` said it takes files.
        #[serde(default)]
        pub files: bool,
        /// With the files' last piece: the paths that were not sent.
        #[serde(default)]
        pub left_out: Vec<String>,
    }
);

wire_default!(
    pub struct HandoverReadParams {
        pub session_id: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub epoch: u64,
        #[ts(type = "number")]
        pub offset: u64,
        /// Read the changed project files, not the conversation.
        #[serde(default)]
        pub files: bool,
    }
);

wire_default!(
    pub struct HandoverReadResult {
        pub data: String,
        #[ts(type = "number")]
        pub size: u64,
    }
);

method!(
    pub HandoverPreviewCall("handover.preview"): HandoverParams => HandoverPreview
);

method!(
    pub HandoverStart("handover.start"): HandoverParams => HandoverStatusResult
);

method!(
    pub HandoverStatus("handover.status"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverBringBack("handover.bring_back"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverClose("handover.close"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverBranchHere("handover.branch_here"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverDecide("handover.decide"): HandoverDecideParams => HandoverStatusResult
);

method!(
    pub HandoverHello("handover.hello"): HandoverPeerParams => HandoverHelloResult
);

method!(
    pub HandoverPut("handover.put"): HandoverPutParams => Accepted
);

method!(
    pub HandoverActivate("handover.activate"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverStateCall("handover.state"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverCancel("handover.cancel"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverFreeze("handover.freeze"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverRead("handover.read"): HandoverReadParams => HandoverReadResult
);

method!(
    pub HandoverRelease("handover.release"): HandoverPeerParams => HandoverStatusResult
);

method!(
    pub HandoverUnreturned("handover.unreturned"): HandoverPeerParams => HandoverStatusResult
);

method!(
    /// The user's own call on remote access through the relay.
    pub RemoteEnable("remote.enable"): RemoteParams => RemoteStatusResult
);

method!(
    /// The user's own call on remote access through the relay.
    pub RemoteDisable("remote.disable"): RemoteParams => RemoteStatusResult
);

method!(
    /// The user's own call on remote access through the relay.
    pub RemoteStatus("remote.status"): RemoteParams => RemoteStatusResult
);

wire_default!(
    pub struct RemoteParams {}
);

wire_default!(
    /// What the remote access indicator shows. Missing or unreadable state is off.
    pub struct RemoteStatusResult {
        pub on: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub relay: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub account_email: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub fingerprint: Option<String>,
    }
);
