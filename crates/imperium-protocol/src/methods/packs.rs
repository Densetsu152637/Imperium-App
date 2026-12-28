//! Updates of the instruction packs the user added from outside (protocol 0.132). Adding and
//! removing a source stays in the command line.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

method!(
    /// `packs.list`: every pack source with its pinned and pending version.
    pub PacksList("packs.list"): PacksListParams => PacksListResult
);

wire_default!(
    pub struct PacksListParams {}
);

wire_default!(
    pub struct PacksListResult(pub Vec<PackRow>);
);

wire_default!(
    /// One pack source.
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
);

wire_default!(
    /// A version of a pack: the hash of its content and the commit it was fetched at.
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
);

wire_default!(
    pub struct PackNameParams {
        pub name: String,
    }
);

method!(
    /// `packs.check`: the user's own call: fetch a pack's source and stage what changed.
    pub PacksCheck("packs.check"): PackNameParams => PackRow
);

method!(
    /// `packs.diff`: how the pending version differs from the pinned one.
    pub PacksDiff("packs.diff"): PackDiffParams => PackDiffResult
);

wire_default!(
    pub struct PackDiffParams {
        pub name: String,
        /// Every changed line, not a shortened list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub full: Option<bool>,
    }
);

wire_default!(
    pub struct PackDiffResult {
        /// The pending version's hash, which `packs.accept` takes.
        pub hash: String,
        pub files: Vec<PackFileChange>,
        /// Whether lines were left out of a file's diff.
        pub truncated: bool,
    }
);

wire_default!(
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
);

wire_default!(
    /// Something in an update the user should read before accepting.
    pub struct PackFinding {
        /// The line it is about, when there is one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub line: Option<u32>,
        pub text: String,
        pub loosening: bool,
    }
);

method!(
    /// `packs.accept`: the user's own call: pin the pending version.
    pub PacksAccept("packs.accept"): PackAcceptParams => PackRow
);

wire_default!(
    pub struct PackAcceptParams {
        pub name: String,
        /// The full hash of the version the user read.
        pub hash: String,
        /// The user's separate yes to the findings that may loosen.
        #[serde(default)]
        pub loosening_confirmed: bool,
    }
);

method!(
    /// `packs.reject`: the user's own call: drop the pending version and keep the pinned one.
    pub PacksReject("packs.reject"): PackNameParams => PackRow
);
