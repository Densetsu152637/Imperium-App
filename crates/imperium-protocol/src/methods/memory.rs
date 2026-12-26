//! History of memory entries (protocol 0.131). The daemon serves these to local clients only.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

/// Names one entry or `Memory.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryHistoryTarget {
    /// Absent for the global scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub environment_id: Option<String>,
    pub name: String,
}

/// `memory.history`: the changes of one entry, newest first.
#[derive(Debug)]
pub struct MemoryHistory;

impl Method for MemoryHistory {
    const NAME: &'static str = "memory.history";
    type Params = MemoryHistoryTarget;
    type Result = MemoryHistoryResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryHistoryResult {
    #[serde(default)]
    pub changes: Vec<MemoryChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryChange {
    pub rev: String,
    #[ts(type = "number")]
    #[serde(default)]
    pub at_ms: u64,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_id: Option<String>,
}

/// `memory.show`: an entry as it was at a revision.
#[derive(Debug)]
pub struct MemoryShow;

impl Method for MemoryShow {
    const NAME: &'static str = "memory.show";
    type Params = MemoryShowParams;
    type Result = MemoryShowResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryShowParams {
    pub target: MemoryHistoryTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rev: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryShowResult {
    pub text: String,
}

/// `memory.restore`: write an old revision back, as a new write.
#[derive(Debug)]
pub struct MemoryRestore;

impl Method for MemoryRestore {
    const NAME: &'static str = "memory.restore";
    type Params = MemoryRestoreParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryRestoreParams {
    pub target: MemoryHistoryTarget,
    pub rev: String,
}

/// `memory.history_purge`: the user's own call: delete one entry's history.
#[derive(Debug)]
pub struct MemoryHistoryPurge;

impl Method for MemoryHistoryPurge {
    const NAME: &'static str = "memory.history_purge";
    type Params = MemoryHistoryTarget;
    type Result = Accepted;
}
