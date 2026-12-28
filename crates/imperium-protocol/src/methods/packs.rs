//! Updates of the instruction packs the user added from outside (protocol 0.132). Adding and
//! removing a source stays in the command line.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

/// `packs.list`: every pack source with its pinned and pending version.
#[derive(Debug)]
pub struct PacksList;

impl Method for PacksList {
    const NAME: &'static str = "packs.list";
    type Params = PacksListParams;
    type Result = PacksListResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PacksListParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PacksListResult(pub Vec<PackRow>);

/// One pack source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackRow {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pinned: Option<PackVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pending: Option<PackVersion>,
}

/// A version of a pack: the hash of its content and the commit it was fetched at.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackVersion {
    pub hash: String,
    pub commit: String,
    /// Findings that may loosen what agents must do; on a pending version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub loosening: Option<u32>,
    /// The other findings; on a pending version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notes: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackNameParams {
    pub name: String,
}

/// `packs.check`: the user's own call: fetch a pack's source and stage what changed.
#[derive(Debug)]
pub struct PacksCheck;

impl Method for PacksCheck {
    const NAME: &'static str = "packs.check";
    type Params = PackNameParams;
    type Result = PackRow;
}

/// `packs.diff`: how the pending version differs from the pinned one.
#[derive(Debug)]
pub struct PacksDiff;

impl Method for PacksDiff {
    const NAME: &'static str = "packs.diff";
    type Params = PackDiffParams;
    type Result = PackDiffResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackDiffParams {
    pub name: String,
    /// Every changed line, not a shortened list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub full: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackDiffResult {
    /// The pending version's hash, which `packs.accept` takes.
    pub hash: String,
    pub files: Vec<PackFileChange>,
    /// Whether lines were left out of a file's diff.
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackFileChange {
    pub path: String,
    #[ts(type = "\"manifest\" | \"rules\" | \"prompts\" | \"lessons\" | \"other\"")]
    pub area: String,
    #[ts(type = "\"added\" | \"removed\" | \"changed\"")]
    pub change: String,
    pub findings: Vec<PackFinding>,
    /// Pack text: a client shows it as plain text only.
    pub diff: String,
}

/// Something in an update the user should read before accepting.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackFinding {
    /// The line it is about, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub line: Option<u32>,
    pub text: String,
    pub loosening: bool,
}

/// `packs.accept`: the user's own call: pin the pending version.
#[derive(Debug)]
pub struct PacksAccept;

impl Method for PacksAccept {
    const NAME: &'static str = "packs.accept";
    type Params = PackAcceptParams;
    type Result = PackRow;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PackAcceptParams {
    pub name: String,
    /// The full hash of the version the user read.
    pub hash: String,
    /// The user's separate yes to the findings that may loosen.
    #[serde(default)]
    pub loosening_confirmed: bool,
}

/// `packs.reject`: the user's own call: drop the pending version and keep the pinned one.
#[derive(Debug)]
pub struct PacksReject;

impl Method for PacksReject {
    const NAME: &'static str = "packs.reject";
    type Params = PackNameParams;
    type Result = PackRow;
}
