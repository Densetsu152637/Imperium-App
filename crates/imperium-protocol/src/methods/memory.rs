//! History of memory entries, consolidation and branch overlays (protocol 0.131). The daemon
//! serves these to local clients only.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

wire_default!(
    /// Names one entry or `Memory.md`.
    pub struct MemoryHistoryTarget {
        /// Absent for the global scope.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        pub name: String,
    }
);

method!(
    /// `memory.history`: the changes of one entry, newest first.
    pub MemoryHistory("memory.history"): MemoryHistoryTarget => MemoryHistoryResult
);

wire_default!(
    pub struct MemoryHistoryResult {
        #[serde(default)]
        pub changes: Vec<MemoryChange>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub warning: Option<String>,
    }
);

wire_default!(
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
);

method!(
    /// `memory.show`: an entry as it was at a revision.
    pub MemoryShow("memory.show"): MemoryShowParams => MemoryShowResult
);

wire_default!(
    pub struct MemoryShowParams {
        pub target: MemoryHistoryTarget,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub rev: Option<String>,
    }
);

wire_default!(
    pub struct MemoryShowResult {
        pub text: String,
    }
);

method!(
    /// `memory.restore`: write an old revision back, as a new write.
    pub MemoryRestore("memory.restore"): MemoryRestoreParams => Accepted
);

wire_default!(
    pub struct MemoryRestoreParams {
        pub target: MemoryHistoryTarget,
        pub rev: String,
    }
);

method!(
    /// `memory.history_purge`: the user's own call: delete one entry's history.
    pub MemoryHistoryPurge("memory.history_purge"): MemoryHistoryTarget => Accepted
);

method!(
    /// `memory.forget`: the user's own call: delete a global entry and record it in the history
    /// (protocol 0.132).
    pub MemoryForget("memory.forget"): MemoryForgetParams => MemoryForgetResult
);

wire_default!(
    pub struct MemoryForgetParams {
        pub name: String,
    }
);

wire_default!(
    pub struct MemoryForgetResult {
        /// False when no entry has that name.
        pub forgotten: bool,
        /// The history could not be written.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub warning: Option<String>,
    }
);

method!(
    /// `memory.consolidate`: the user's own call: run memory consolidation now.
    pub MemoryConsolidate("memory.consolidate"): MemoryConsolidateParams => MemoryConsolidateResult
);

wire_default!(
    pub struct MemoryConsolidateParams {}
);

wire_default!(
    /// What a consolidation run did, by entry name.
    pub struct MemoryConsolidateResult {
        /// Model calls made.
        #[serde(default)]
        pub calls: u32,
        #[serde(default)]
        pub applied: Vec<String>,
        #[serde(default)]
        pub declined: Vec<String>,
    }
);

method!(
    /// `memory.overlay_list`: the user's own call: the memory changes waiting on a branch.
    pub MemoryOverlayList("memory.overlay_list"): MemoryOverlayListParams => MemoryOverlayListResult
);

wire_default!(
    pub struct MemoryOverlayListParams {
        pub session_id: String,
    }
);

wire_default!(
    pub struct MemoryOverlayListResult {
        #[serde(default)]
        pub changes: Vec<MemoryOverlayChange>,
    }
);

wire_default!(
    /// One change waiting over the shared memory.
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
);

wire_default!(
    /// Names one waiting change of a branch, or all of them.
    pub struct MemoryOverlayTarget {
        pub session_id: String,
        /// Absent for every waiting change.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub id: Option<String>,
    }
);

method!(
    /// `memory.overlay_apply`: the user's own call: write waiting changes to the shared memory.
    pub MemoryOverlayApply("memory.overlay_apply"): MemoryOverlayTarget => MemoryOverlayApplyResult
);

wire_default!(
    pub struct MemoryOverlayApplyResult {
        #[serde(default)]
        pub applied: Vec<String>,
        /// The shared text changed since the branch read it: these still wait.
        #[serde(default)]
        pub conflicts: Vec<String>,
    }
);

method!(
    /// `memory.overlay_drop`: the user's own call: discard waiting changes.
    pub MemoryOverlayDrop("memory.overlay_drop"): MemoryOverlayTarget => Accepted
);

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
