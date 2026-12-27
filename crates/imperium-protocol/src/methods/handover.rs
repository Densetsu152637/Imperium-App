//! Handing a conversation to another of the user's computers and back, and remote access through
//! the relay. Declarations only; a daemon that does not serve one answers method-not-found.

use super::*;

/// The most bytes of one `handover.put` or `handover.read` piece.
pub const HANDOVER_PIECE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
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

/// `SessionSummary.away`: where a handed-over conversation is now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionAway {
    pub computer: String,
    #[serde(default)]
    pub state: HandoverState,
}

/// What the user reads before a hand-over.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// The user's calls on the computer that owns the conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HandoverDecideParams {
    pub session_id: String,
    /// `keep` or `erase`; for files that came back, `files` (preview), `apply` or `apply_held`.
    /// Anything else is refused.
    pub choice: String,
}

/// The calls between the two daemons about one conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HandoverPeerParams {
    pub session_id: String,
    #[ts(type = "number")]
    #[serde(default)]
    pub epoch: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HandoverReadResult {
    pub data: String,
    #[ts(type = "number")]
    pub size: u64,
}

#[derive(Debug)]
pub struct HandoverPreviewCall;

impl Method for HandoverPreviewCall {
    const NAME: &'static str = "handover.preview";
    type Params = HandoverParams;
    type Result = HandoverPreview;
}

#[derive(Debug)]
pub struct HandoverStart;

impl Method for HandoverStart {
    const NAME: &'static str = "handover.start";
    type Params = HandoverParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverStatus;

impl Method for HandoverStatus {
    const NAME: &'static str = "handover.status";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverBringBack;

impl Method for HandoverBringBack {
    const NAME: &'static str = "handover.bring_back";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverClose;

impl Method for HandoverClose {
    const NAME: &'static str = "handover.close";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverBranchHere;

impl Method for HandoverBranchHere {
    const NAME: &'static str = "handover.branch_here";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverDecide;

impl Method for HandoverDecide {
    const NAME: &'static str = "handover.decide";
    type Params = HandoverDecideParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverHello;

impl Method for HandoverHello {
    const NAME: &'static str = "handover.hello";
    type Params = HandoverPeerParams;
    type Result = HandoverHelloResult;
}

#[derive(Debug)]
pub struct HandoverPut;

impl Method for HandoverPut {
    const NAME: &'static str = "handover.put";
    type Params = HandoverPutParams;
    type Result = Accepted;
}

#[derive(Debug)]
pub struct HandoverActivate;

impl Method for HandoverActivate {
    const NAME: &'static str = "handover.activate";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverStateCall;

impl Method for HandoverStateCall {
    const NAME: &'static str = "handover.state";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverCancel;

impl Method for HandoverCancel {
    const NAME: &'static str = "handover.cancel";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverFreeze;

impl Method for HandoverFreeze {
    const NAME: &'static str = "handover.freeze";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverRead;

impl Method for HandoverRead {
    const NAME: &'static str = "handover.read";
    type Params = HandoverReadParams;
    type Result = HandoverReadResult;
}

#[derive(Debug)]
pub struct HandoverRelease;

impl Method for HandoverRelease {
    const NAME: &'static str = "handover.release";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

#[derive(Debug)]
pub struct HandoverUnreturned;

impl Method for HandoverUnreturned {
    const NAME: &'static str = "handover.unreturned";
    type Params = HandoverPeerParams;
    type Result = HandoverStatusResult;
}

/// The user's own call on remote access through the relay.
#[derive(Debug)]
pub struct RemoteEnable;

impl Method for RemoteEnable {
    const NAME: &'static str = "remote.enable";
    type Params = RemoteParams;
    type Result = RemoteStatusResult;
}

/// The user's own call on remote access through the relay.
#[derive(Debug)]
pub struct RemoteDisable;

impl Method for RemoteDisable {
    const NAME: &'static str = "remote.disable";
    type Params = RemoteParams;
    type Result = RemoteStatusResult;
}

/// The user's own call on remote access through the relay.
#[derive(Debug)]
pub struct RemoteStatus;

impl Method for RemoteStatus {
    const NAME: &'static str = "remote.status";
    type Params = RemoteParams;
    type Result = RemoteStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemoteParams {}

/// What the remote access indicator shows. Missing or unreadable state is off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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
