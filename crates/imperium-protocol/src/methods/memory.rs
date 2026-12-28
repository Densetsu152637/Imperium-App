//! History of memory entries, consolidation and branch overlays (protocol 0.131). The daemon
//! serves these to local clients only.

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

/// `memory.forget`: the user's own call: delete a global entry and record it in the history
/// (protocol 0.132).
#[derive(Debug)]
pub struct MemoryForget;

impl Method for MemoryForget {
    const NAME: &'static str = "memory.forget";
    type Params = MemoryForgetParams;
    type Result = MemoryForgetResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryForgetParams {
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryForgetResult {
    /// False when no entry has that name.
    pub forgotten: bool,
    /// The history could not be written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub warning: Option<String>,
}

/// `memory.consolidate`: the user's own call: run memory consolidation now.
#[derive(Debug)]
pub struct MemoryConsolidate;

impl Method for MemoryConsolidate {
    const NAME: &'static str = "memory.consolidate";
    type Params = MemoryConsolidateParams;
    type Result = MemoryConsolidateResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryConsolidateParams {}

/// What a consolidation run did, by entry name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryConsolidateResult {
    /// Model calls made.
    #[serde(default)]
    pub calls: u32,
    #[serde(default)]
    pub applied: Vec<String>,
    #[serde(default)]
    pub declined: Vec<String>,
}

/// `memory.overlay_list`: the user's own call: the memory changes waiting on a branch.
#[derive(Debug)]
pub struct MemoryOverlayList;

impl Method for MemoryOverlayList {
    const NAME: &'static str = "memory.overlay_list";
    type Params = MemoryOverlayListParams;
    type Result = MemoryOverlayListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryOverlayListParams {
    pub session_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryOverlayListResult {
    #[serde(default)]
    pub changes: Vec<MemoryOverlayChange>,
}

/// One change waiting over the shared memory.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryOverlayChange {
    /// Names the change to `memory.overlay_apply` and `memory.overlay_drop`; opaque.
    pub id: String,
    /// A `Memory.md` section; a global entry otherwise.
    #[serde(default)]
    pub section: bool,
    pub name: String,
    /// The shared text when the branch first changed it; absent when there was none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base: Option<String>,
    /// The new text; absent is a forget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
}

/// Names one waiting change of a branch, or all of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryOverlayTarget {
    pub session_id: String,
    /// Absent for every waiting change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub id: Option<String>,
}

/// `memory.overlay_apply`: the user's own call: write waiting changes to the shared memory.
#[derive(Debug)]
pub struct MemoryOverlayApply;

impl Method for MemoryOverlayApply {
    const NAME: &'static str = "memory.overlay_apply";
    type Params = MemoryOverlayTarget;
    type Result = MemoryOverlayApplyResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryOverlayApplyResult {
    #[serde(default)]
    pub applied: Vec<String>,
    /// The shared text changed since the branch read it: these still wait.
    #[serde(default)]
    pub conflicts: Vec<String>,
}

/// `memory.overlay_drop`: the user's own call: discard waiting changes.
#[derive(Debug)]
pub struct MemoryOverlayDrop;

impl Method for MemoryOverlayDrop {
    const NAME: &'static str = "memory.overlay_drop";
    type Params = MemoryOverlayTarget;
    type Result = Accepted;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_overlay_target_without_an_id_is_every_change() {
        let target: MemoryOverlayTarget =
            serde_json::from_value(json!({"session_id": "s"})).unwrap();
        assert_eq!(target.id, None);
        assert!(serde_json::to_value(&target).unwrap().get("id").is_none());
        let change: MemoryOverlayChange =
            serde_json::from_value(json!({"id": "c", "name": "n"})).unwrap();
        assert!(!change.section && change.base.is_none() && change.text.is_none());
    }
}
