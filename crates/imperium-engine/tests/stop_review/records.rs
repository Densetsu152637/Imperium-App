//! On-disk input records for the synthetic host replay.

use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Vectors {
    pub schema: String,
    pub task: String,
    pub cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Case {
    pub id: String,
    pub subject: String,
    pub required: Vec<String>,
    pub origins: BTreeMap<String, Option<String>>,
    pub defects: BTreeMap<String, Defect>,
    pub variants: Vec<Variant>,
    pub orders: Vec<Order>,
    pub events: Vec<Event>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Defect {
    pub input: String,
    pub deduction: String,
    pub location: String,
    pub impact: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Variant {
    Ordinary,
    Debate,
    DebateLineage,
}

#[derive(Clone, Copy, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Order {
    Forward,
    Reverse,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Event {
    pub event: String,
    pub revision: String,
    pub artifact: String,
    pub artifact_sha256: String,
    pub methods: BTreeMap<String, Method>,
    pub delta: Option<Attempt>,
    pub advice: Option<Attempt>,
    pub observations: Vec<Observation>,
    pub checks: Vec<Check>,
    pub withdrawals: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Method {
    pub first: Attempt,
    pub retry: Option<Attempt>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Attempt {
    pub id: String,
    pub completion: Completion,
    pub units: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Completion {
    Complete,
    Transient,
    Unavailable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    pub id: String,
    pub source: String,
    pub origin: Option<String>,
    pub revision: String,
    pub defect: String,
    pub prediction: Prediction,
    pub check: Option<String>,
}

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Prediction {
    Pass,
    Fail,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Check {
    pub id: String,
    pub subject: String,
    pub revision: String,
    pub artifact_sha256: String,
    pub defect: String,
    pub result: CheckResult,
    pub confidence: Confidence,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum CheckResult {
    Measured { expected: i64, actual: i64 },
    Lost,
}

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Confidence {
    Medium,
    High,
}
