//! Settings export and import with proposals, team sync, bundle signing pins and bundle import.
//! Declarations only; a daemon that does not serve one answers method-not-found.

use super::*;

/// The bundle format whose manifest may name a signer (`BundleManifest.signer`).
pub const BUNDLE_FORMAT_SIGNED: &str = "1.1";

method!(
    /// `config.export`: the user's shareable settings as TOML text.
    pub ConfigExport("config.export"): ConfigExportParams => ConfigExportResult
);

wire_default!(
    pub struct ConfigExportParams {}
);

wire_default!(
    pub struct ConfigExportResult {
        pub text: String,
    }
);

method!(
    /// `config.import`: takes the file's text, never a path. The user's own call.
    pub ConfigImport("config.import"): ConfigImportParams => ConfigImportResult
);

wire_default!(
    pub struct ConfigImportParams {
        pub text: String,
    }
);

wire_float!(
    #[derive(Default)]
    pub struct ConfigImportResult {
        #[serde(default)]
        pub proposals: Vec<ConfigProposal>,
        /// Unknown keys and dropped fields, one line each.
        #[serde(default)]
        pub notices: Vec<String>,
    }
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum ProposalKind {
        #[default]
        Setting,
        Extension,
        Template,
    }
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum ProposalState {
        #[default]
        Pending,
        Accepted,
        Declined,
    }
);

wire_float!(
    /// A change waiting for the user's yes (`<data>/sync/proposals.json`).
    #[derive(Default)]
    pub struct ConfigProposal {
        pub id: String,
        pub kind: ProposalKind,
        /// `import` or `team:<name>@<commit>`.
        pub source: String,
        pub unit: String,
        pub entry_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "unknown")]
        pub before: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "unknown")]
        pub after: Option<serde_json::Value>,
        #[serde(default)]
        pub state: ProposalState,
        /// Why accepting changes nothing now, such as `overridden by app settings`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub note: Option<String>,
    }
);

method!(
    pub ConfigProposals("config.proposals"): ConfigProposalsParams => ConfigProposalsResult
);

wire_default!(
    pub struct ConfigProposalsParams {}
);

wire_float!(
    #[derive(Default)]
    pub struct ConfigProposalsResult {
        #[serde(default)]
        pub proposals: Vec<ConfigProposal>,
    }
);

method!(
    pub ConfigAccept("config.accept"): ConfigProposalRef => Accepted
);

method!(
    pub ConfigDecline("config.decline"): ConfigProposalRef => Accepted
);

wire_default!(
    pub struct ConfigProposalRef {
        pub id: String,
    }
);

method!(
    /// `session.import`: stores a bundle as a new, archived, read-only session. The user's own call.
    pub SessionImport("session.import"): SessionImportParams => SessionImportResult
);

wire_default!(
    pub struct SessionImportParams {
        pub path: String,
        #[serde(default)]
        pub searchable: bool,
    }
);

wire_default!(
    pub struct SessionImportResult {
        pub session_id: String,
        /// What the user must be told, such as that a signature does not make content safe.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub notice: Option<String>,
    }
);

wire_default!(
    /// `SessionSummary.imported_from`: what an imported session is labelled with.
    pub struct ImportedFrom {
        pub bundle_sha256: String,
        pub source_id: String,
        /// The signer's public key, hex; none for an unsigned bundle.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub signer: Option<String>,
    }
);

method!(
    /// `signing.pin`: names a signer's fingerprint; an empty name removes it. The user's own call.
    pub SigningPin("signing.pin"): SigningPinEntry => Accepted
);

wire_default!(
    pub struct SigningPinEntry {
        pub fingerprint: String,
        pub name: String,
    }
);

method!(
    pub SigningPins("signing.pins"): SigningPinsParams => SigningPinsResult
);

wire_default!(
    pub struct SigningPinsParams {}
);

wire_default!(
    pub struct SigningPinsResult {
        #[serde(default)]
        pub pins: Vec<SigningPinEntry>,
    }
);

method!(
    pub TeamJoin("team.join"): TeamJoinParams => TeamStatusResult
);

wire_default!(
    pub struct TeamJoinParams {
        pub url: String,
    }
);

method!(
    pub TeamPull("team.pull"): TeamStatusParams => TeamStatusResult
);

method!(
    pub TeamLeave("team.leave"): TeamStatusParams => Accepted
);

method!(
    pub TeamStatus("team.status"): TeamStatusParams => TeamStatusResult
);

wire_default!(
    pub struct TeamStatusParams {}
);

wire_default!(
    pub struct TeamStatusResult {
        pub joined: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub commit: Option<String>,
        #[serde(default)]
        pub rules: Vec<TeamRule>,
        #[serde(default)]
        pub notices: Vec<String>,
    }
);

wire_default!(
    /// One rule the team repository holds, and whether it decides here.
    pub struct TeamRule {
        /// Which spelling it was written in: `permissions.rules` or the allow, ask and deny lists.
        pub spelling: String,
        pub tool: String,
        #[serde(default)]
        pub pattern: String,
        /// `allow`, `ask` or `deny`.
        pub action: String,
        #[serde(default)]
        pub ignored: bool,
        /// An allow the user has not accepted decides nothing.
        #[serde(default)]
        pub accepted: bool,
    }
);

method!(
    /// `team.ignore`: marks a team rule ignored, or clears the mark. The user's own call.
    pub TeamIgnore("team.ignore"): TeamIgnoreParams => Accepted
);

wire_default!(
    pub struct TeamIgnoreParams {
        pub spelling: String,
        pub tool: String,
        #[serde(default)]
        pub pattern: String,
        pub action: String,
        pub ignored: bool,
    }
);

method!(
    /// `team.bind`: creates an environment from a team template with folders the user picked.
    pub TeamBind("team.bind"): TeamBindParams => TeamBindResult
);

wire_default!(
    pub struct TeamBindParams {
        pub template: String,
        /// The folder for each of the template's slot names. No path comes from the team repository.
        #[serde(default)]
        pub folders: BTreeMap<String, String>,
    }
);

wire_default!(
    pub struct TeamBindResult {
        pub environment_id: String,
    }
);

method!(
    /// `team.push`: commits the user's team-scope values to the team repository.
    pub TeamPush("team.push"): TeamPushParams => TeamPushResult
);

wire_default!(
    pub struct TeamPushParams {
        pub message: String,
        #[serde(default)]
        pub dry_run: bool,
    }
);

wire_default!(
    pub struct TeamPushResult {
        pub diff: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub commit: Option<String>,
    }
);
