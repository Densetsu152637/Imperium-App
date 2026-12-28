//! Work sent to a paired computer: what the two daemons say to each other over the pool channel,
//! and the user's calls about dispatch, the audit log and forgetting a task. Declarations only.

use super::*;

/// The most bytes of one chunk of a pool request body, so that heartbeats interleave.
pub const POOL_CHUNK_BYTES: u64 = 256 * 1024;
/// The most bytes of one pool request body; a larger one is refused with a reason.
pub const POOL_BODY_BYTES: u64 = 32 * 1024 * 1024;

wire_copy!(
    /// How the two computers reach each other.
    #[serde(rename_all = "snake_case")]
    pub enum PoolPath {
        Lan,
        Relay,
        /// A path a later version added; treated as no more trusted than the relay.
        #[serde(other)]
        Unknown,
    }
);

wire_float!(
    /// What the prompter asks of a worker over the pool channel. Never a daemon method, and the
    /// prompter accepts none from a worker.
    #[serde(tag = "method", content = "params")]
    pub enum PoolRequest {
        #[serde(rename = "pool.infer")]
        Infer(PoolInfer),
        #[serde(rename = "pool.snapshot_have")]
        SnapshotHave(PoolSnapshotHave),
        #[serde(rename = "pool.snapshot_put")]
        SnapshotPut(PoolSnapshotPut),
        #[serde(rename = "pool.session_start")]
        SessionStart(PoolSessionStart),
        #[serde(rename = "pool.session_cancel")]
        SessionCancel(PoolTaskRef),
        #[serde(rename = "pool.forget")]
        Forget(PoolTaskRef),
    }
);

wire_float!(
    /// A model call for the worker to run; the reply streams back under the request's id.
    #[derive(Default)]
    pub struct PoolInfer {
        pub model: String,
        #[ts(type = "unknown")]
        pub request: serde_json::Value,
    }
);

wire_default!(
    pub struct PoolSnapshotHave {
        pub project_id: String,
        pub commits: Vec<String>,
    }
);

wire_default!(
    /// One piece of a snapshot: a git bundle with one head under `refs/pool/`, or a tar.
    pub struct PoolSnapshotPut {
        pub project_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub commit: Option<String>,
        #[serde(default)]
        pub tar: bool,
        #[ts(type = "number")]
        pub offset: u64,
        /// Base64.
        pub data: String,
        #[serde(default)]
        pub last: bool,
    }
);

wire_float!(
    #[derive(Default)]
    pub struct PoolSessionStart {
        pub task_id: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub epoch: u64,
        pub project_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub commit: Option<String>,
        pub prompt: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub model: Option<String>,
        /// False: the task may not change files.
        #[serde(default)]
        pub writer: bool,
        /// The secrets the user granted to this task. Held in memory only, never written.
        #[serde(default)]
        pub grants: Vec<PoolSecretGrant>,
        /// The conversation so far, when a task is resumed on another worker.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "unknown")]
        pub transcript: Option<serde_json::Value>,
        /// The shipped Ratio profile the task runs, by name: never its source.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub profile: Option<String>,
        /// The closure hash of `profile`; another version is refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub profile_hash: Option<String>,
        /// The key of the profile's tape, in hex; none asks for no tape.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub tape_key: Option<String>,
    }
);

/// A granted secret's value. Its `Debug` form never shows the value.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PoolSecretGrant {
    pub name: String,
    pub value: String,
}

impl std::fmt::Debug for PoolSecretGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolSecretGrant")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

wire_default!(
    pub struct PoolSessionStarted {
        /// How long the worker keeps the task running without hearing from the prompter.
        #[serde(default)]
        pub lease_s: u32,
    }
);

wire_default!(
    pub struct PoolTaskRef {
        pub task_id: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub epoch: u64,
    }
);

wire_default!(
    /// What would leave this computer, shown before anything is sent.
    pub struct PoolDispatchPreview {
        pub id: String,
        pub worker: String,
        #[serde(default)]
        pub sent: Vec<String>,
        #[serde(default)]
        pub left_out: Vec<PoolLeftOut>,
        #[serde(default)]
        #[ts(type = "number")]
        pub bytes: u64,
        /// The names of secrets that may be granted; never values.
        #[serde(default)]
        pub grantable: Vec<String>,
    }
);

wire_default!(
    pub struct PoolLeftOut {
        pub path: String,
        pub reason: String,
    }
);

method!(
    /// `pool.dispatch_preview`: the preview waiting for the user in a session.
    pub PoolDispatchPreviewGet("pool.dispatch_preview"): PoolDispatchPreviewParams => PoolDispatchPreviewResult
);

wire_default!(
    pub struct PoolDispatchPreviewParams {
        pub session_id: String,
    }
);

wire_default!(
    pub struct PoolDispatchPreviewResult {
        #[serde(default)]
        pub previews: Vec<PoolDispatchPreview>,
    }
);

method!(
    /// `pool.dispatch_decide`: the user's answer to a preview. Only the user's own call; a grant is
    /// never made by an agent or a rule.
    pub PoolDispatchDecide("pool.dispatch_decide"): PoolDispatchDecideParams => Accepted
);

wire_default!(
    pub struct PoolDispatchDecideParams {
        pub session_id: String,
        pub preview_id: String,
        #[serde(default)]
        pub send: bool,
        #[serde(default)]
        pub grants: Vec<String>,
    }
);

method!(
    /// `pool.audit`: this computer's pool audit entries, newest first. User-only and read-only.
    pub PoolAudit("pool.audit"): PoolAuditParams => PoolAuditResult
);

wire_default!(
    pub struct PoolAuditParams {
        /// Only entries older than this entry id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        pub before: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub limit: Option<u32>,
    }
);

wire_default!(
    pub struct PoolAuditResult {
        #[serde(default)]
        pub entries: Vec<PoolAuditEntry>,
    }
);

wire_default!(
    /// Never holds a secret's value.
    pub struct PoolAuditEntry {
        #[ts(type = "number")]
        pub id: u64,
        pub at: String,
        pub peer: String,
        pub action: String,
        #[serde(default)]
        pub detail: String,
    }
);
