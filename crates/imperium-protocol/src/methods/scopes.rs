//! Reading a session's task scopes (`harness.task_scope`, protocol 0.131); local user only.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

method!(
    /// `scope.list`: an agent's scopes and pins.
    pub ScopeList("scope.list"): ScopeListParams => ScopeListResult
);

wire_default!(
    pub struct ScopeListParams {
        pub session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub agent_id: Option<String>,
    }
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum ScopeState {
        Open,
        #[default]
        Closed,
        Ejected,
    }
);

wire_default!(
    pub struct ScopeEntry {
        pub id: String,
        /// Untrusted.
        pub title: String,
        pub state: ScopeState,
        #[ts(type = "number")]
        #[serde(default)]
        pub tokens: u64,
    }
);

wire_default!(
    pub struct ScopeListResult {
        #[serde(default)]
        pub scopes: Vec<ScopeEntry>,
        #[serde(default)]
        pub pins: Vec<String>,
    }
);

method!(
    /// `scope.read`: the stored text of a scope, shown to the user only.
    pub ScopeRead("scope.read"): ScopeReadParams => ScopeReadResult
);

wire_default!(
    pub struct ScopeReadParams {
        pub session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub agent_id: Option<String>,
        pub scope: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null")]
        pub offset: Option<u64>,
    }
);

wire_default!(
    pub struct ScopeReadResult {
        #[serde(default)]
        pub parts: Vec<String>,
        #[serde(default)]
        pub truncated: bool,
        #[serde(default)]
        pub untrusted: bool,
        #[serde(default)]
        pub local_only: bool,
        /// Why the stored copy cannot be shown.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub missing: Option<String>,
    }
);
