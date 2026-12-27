use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};

/// The version of the trace shape.
pub const TRACE_VERSION: u32 = 1;

/// The longest name a trace may carry.
const MAX_NAME: usize = 128;

/// A short identifier: ASCII letters, digits and `._:/+-`. No spaces, so no prose.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct Name(String);

impl Name {
    /// `text` as a name, or `None` when it is empty, too long or has another character.
    pub fn new(text: &str) -> Option<Name> {
        let fits = !text.is_empty()
            && text.len() <= MAX_NAME
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/+-".contains(&b));
        fits.then(|| Name(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Name::new(&text).ok_or_else(|| serde::de::Error::custom("not a name"))
    }
}

/// A value that may be absent for a stated reason. Absence is never read as zero or success.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "status",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Reported<T> {
    Reported(T),
    Unsupported,
    Missing,
    Redacted,
}

/// What the caller froze before the run. The trace must match it.
#[derive(Debug, Clone)]
pub struct Frozen {
    /// The model that alone may reason.
    pub model: Name,
    pub checkpoint: Name,
    pub profile: Name,
    /// The approved tool, retrieval and memory services.
    pub services: BTreeSet<Name>,
    pub reference_index: Name,
    /// The visual components of an image-capable run.
    pub visual: Option<Visual>,
    /// The scores every trace must report or mark absent.
    pub scores: BTreeSet<Name>,
    /// The capabilities both the server and the App must answer for.
    pub capabilities: BTreeSet<Name>,
    /// Task families the development of the workflows never saw.
    pub unseen_families: BTreeSet<Name>,
}

/// What a trace is checked as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// A pinned, synthetic, CPU-only fixture: no GPU, download or live model.
    Fixture,
    /// The authorized evaluation: live, with measured speed.
    Evaluation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Synthetic,
    Live,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub schema_version: u32,
    pub origin: Origin,
    pub task: Task,
    pub binding: Binding,
    pub runtime: Runtime,
    pub fingerprint: Fingerprint,
    pub reset: Reset,
    pub capabilities: Capabilities,
    pub scores: BTreeMap<Name, Reported<f64>>,
    pub attempts: Vec<Attempt>,
    pub activities: Vec<Activity>,
    pub charges: Vec<Charge>,
    pub deliveries: Vec<Delivery>,
    /// The totals the producer states; they must equal what the trace adds up to.
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    pub root_outcome_id: Name,
    pub task_id: Name,
    pub seed: u64,
    pub checkpoint: Name,
    /// The frozen workflow that ran, and its digest.
    pub workflow: Name,
    pub workflow_digest: Name,
    pub family: Name,
    pub images: u32,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// What the run was bound to, each as a revision or digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub workflow_revision: Name,
    pub program: Name,
    pub model: Name,
    pub prompt: Name,
    pub tool_schemas: Name,
    pub permissions: Name,
    pub context: Name,
    pub compaction: Name,
    pub thinking_limits: Name,
    pub sampling: Name,
    pub runtime_settings: Name,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Runtime {
    pub profile: Profile,
    pub predicted_per_second: f64,
    /// Whether the speed was measured; a fixture's value is not.
    pub measured: bool,
    pub gpu: bool,
    pub downloads: u32,
    pub live_model: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: Name,
}

/// The visual route of an image-capable run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Visual {
    pub preprocessing: Name,
    pub encoder: Name,
    pub adapter: Name,
    pub route: Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fingerprint {
    pub runtime: Name,
    pub weights: Name,
    pub visual: Option<Visual>,
}

/// The receipt that the task started from reset state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reset {
    pub task_id: Name,
    pub receipt: Name,
    pub reference_index: Name,
    pub services: BTreeSet<Name>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Verified,
    Unsupported,
    Missing,
}

/// What the server and the App each showed they can do, verified apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub server: BTreeMap<Name, Capability>,
    pub app: BTreeMap<Name, Capability>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptKind {
    First,
    Repair,
    Retry,
    Child,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    Error,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub id: Name,
    /// The activity that started this attempt, for a child call.
    pub parent: Option<Name>,
    pub kind: AttemptKind,
    pub status: Status,
    /// The revision of the answer this attempt worked towards.
    pub revision: u32,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Model,
    Planning,
    Memory,
    Retrieval,
    Tool,
    Verification,
    /// Visual preprocessing, encoding or adapting.
    Features,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Features {
    pub image: Name,
    pub cache_hit: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Activity {
    pub id: Name,
    pub attempt: Name,
    pub kind: ActivityKind,
    /// The model, service or component that did the work; `runtime` for the App's own checks.
    pub actor: Name,
    /// The reset receipt of the state this used.
    pub state: Name,
    pub start_ms: u64,
    pub end_ms: u64,
    pub tokens: Reported<Tokens>,
    pub features: Option<Features>,
    /// How many child calls this started.
    pub child_calls: u32,
    pub charges: Vec<Name>,
    pub evidence: Name,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Resource {
    Compute,
    Memory,
    Service,
    Call,
}

/// One allocation or service transaction. Activities that share it name the same charge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Charge {
    pub id: Name,
    /// The identity of the allocation or transaction: billed once, whatever overlaps it.
    pub transaction: Name,
    pub resource: Resource,
    pub quantity: u64,
    pub reserve_micro_usd: u64,
    pub settled_micro_usd: u64,
    pub actual_micro_usd: u64,
    pub uncertainty_micro_usd: Reported<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub digest: Name,
    pub receipt: Name,
    pub revision: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub seq: u32,
    pub digest: Name,
    pub receipt: Name,
}

/// The delivery side of one attempt, each step apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delivery {
    pub task_id: Name,
    pub attempt: Name,
    pub revision: u32,
    pub opportunity: bool,
    pub offered: bool,
    pub used: bool,
    pub terminated: bool,
    pub obligations_due: BTreeSet<Name>,
    /// The digest of the answer offered for publication.
    pub candidate: Option<Name>,
    pub delivered: Option<Answer>,
    pub effects: Vec<Effect>,
    /// The checks that covered this attempt.
    pub checks: BTreeSet<Name>,
    /// The digests of what the answer was made from.
    pub lineage: BTreeSet<Name>,
}

/// Each counted once for the whole parent task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Totals {
    /// The root's elapsed time, not the sum of overlapping spans.
    pub elapsed_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Model calls whose tokens were not reported.
    pub uncounted_calls: u64,
    pub model_calls: u64,
    pub child_calls: u64,
    pub first_attempts: u64,
    pub repairs: u64,
    pub retries: u64,
    pub errors: u64,
    pub cancellations: u64,
    pub settled_micro_usd: u64,
    pub actual_micro_usd: u64,
}

/// An accepted trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accounting {
    pub totals: Totals,
    /// Whether the trace can stand as a live quality result. A fixture never does.
    pub live_result: bool,
}

/// Why a trace was refused: the rule and the name of what broke it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub rule: &'static str,
    pub at: String,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "trace refused: {} ({})", self.rule, self.at)
    }
}

impl std::error::Error for Refusal {}
