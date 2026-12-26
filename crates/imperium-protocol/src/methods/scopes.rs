//! Reading a session's task scopes (`harness.task_scope`, protocol 0.131); local user only.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

/// `scope.list`: an agent's scopes and pins.
#[derive(Debug)]
pub struct ScopeList;

impl Method for ScopeList {
    const NAME: &'static str = "scope.list";
    type Params = ScopeListParams;
    type Result = ScopeListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScopeListParams {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ScopeState {
    Open,
    #[default]
    Closed,
    Ejected,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScopeEntry {
    pub id: String,
    /// Untrusted.
    pub title: String,
    pub state: ScopeState,
    #[ts(type = "number")]
    #[serde(default)]
    pub tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScopeListResult {
    #[serde(default)]
    pub scopes: Vec<ScopeEntry>,
    #[serde(default)]
    pub pins: Vec<String>,
}

/// `scope.read`: the stored text of a scope, shown to the user only.
#[derive(Debug)]
pub struct ScopeRead;

impl Method for ScopeRead {
    const NAME: &'static str = "scope.read";
    type Params = ScopeReadParams;
    type Result = ScopeReadResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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
