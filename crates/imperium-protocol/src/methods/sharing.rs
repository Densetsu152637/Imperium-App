//! Settings export and import with proposals, team sync, bundle signing pins and bundle import.
//! Declarations only; a daemon that does not serve one answers method-not-found.

use super::*;

/// The bundle format whose manifest may name a signer (`BundleManifest.signer`).
pub const BUNDLE_FORMAT_SIGNED: &str = "1.1";

/// `config.export`: the user's shareable settings as TOML text.
#[derive(Debug)]
pub struct ConfigExport;

impl Method for ConfigExport {
    const NAME: &'static str = "config.export";
    type Params = ConfigExportParams;
    type Result = ConfigExportResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfigExportParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfigExportResult {
    pub text: String,
}

/// `config.import`: takes the file's text, never a path. The user's own call.
#[derive(Debug)]
pub struct ConfigImport;

impl Method for ConfigImport {
    const NAME: &'static str = "config.import";
    type Params = ConfigImportParams;
    type Result = ConfigImportResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfigImportParams {
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfigImportResult {
    #[serde(default)]
    pub proposals: Vec<ConfigProposal>,
    /// Unknown keys and dropped fields, one line each.
    #[serde(default)]
    pub notices: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProposalKind {
    #[default]
    Setting,
    Extension,
    Template,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ProposalState {
    #[default]
    Pending,
    Accepted,
    Declined,
}

/// A change waiting for the user's yes (`<data>/sync/proposals.json`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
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

#[derive(Debug)]
pub struct ConfigProposals;

impl Method for ConfigProposals {
    const NAME: &'static str = "config.proposals";
    type Params = ConfigProposalsParams;
    type Result = ConfigProposalsResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfigProposalsParams {}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfigProposalsResult {
    #[serde(default)]
    pub proposals: Vec<ConfigProposal>,
}

#[derive(Debug)]
pub struct ConfigAccept;

impl Method for ConfigAccept {
    const NAME: &'static str = "config.accept";
    type Params = ConfigProposalRef;
    type Result = Accepted;
}

#[derive(Debug)]
pub struct ConfigDecline;

impl Method for ConfigDecline {
    const NAME: &'static str = "config.decline";
    type Params = ConfigProposalRef;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ConfigProposalRef {
    pub id: String,
}

/// `session.import`: stores a bundle as a new, archived, read-only session. The user's own call.
#[derive(Debug)]
pub struct SessionImport;

impl Method for SessionImport {
    const NAME: &'static str = "session.import";
    type Params = SessionImportParams;
    type Result = SessionImportResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionImportParams {
    pub path: String,
    #[serde(default)]
    pub searchable: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionImportResult {
    pub session_id: String,
    /// What the user must be told, such as that a signature does not make content safe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub notice: Option<String>,
}

/// `SessionSummary.imported_from`: what an imported session is labelled with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportedFrom {
    pub bundle_sha256: String,
    pub source_id: String,
    /// The signer's public key, hex; none for an unsigned bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub signer: Option<String>,
}

/// `signing.pin`: names a signer's fingerprint; an empty name removes it. The user's own call.
#[derive(Debug)]
pub struct SigningPin;

impl Method for SigningPin {
    const NAME: &'static str = "signing.pin";
    type Params = SigningPinEntry;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SigningPinEntry {
    pub fingerprint: String,
    pub name: String,
}

#[derive(Debug)]
pub struct SigningPins;

impl Method for SigningPins {
    const NAME: &'static str = "signing.pins";
    type Params = SigningPinsParams;
    type Result = SigningPinsResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SigningPinsParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SigningPinsResult {
    #[serde(default)]
    pub pins: Vec<SigningPinEntry>,
}

#[derive(Debug)]
pub struct TeamJoin;

impl Method for TeamJoin {
    const NAME: &'static str = "team.join";
    type Params = TeamJoinParams;
    type Result = TeamStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamJoinParams {
    pub url: String,
}

#[derive(Debug)]
pub struct TeamPull;

impl Method for TeamPull {
    const NAME: &'static str = "team.pull";
    type Params = TeamStatusParams;
    type Result = TeamStatusResult;
}

#[derive(Debug)]
pub struct TeamLeave;

impl Method for TeamLeave {
    const NAME: &'static str = "team.leave";
    type Params = TeamStatusParams;
    type Result = Accepted;
}

#[derive(Debug)]
pub struct TeamStatus;

impl Method for TeamStatus {
    const NAME: &'static str = "team.status";
    type Params = TeamStatusParams;
    type Result = TeamStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamStatusParams {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// One rule the team repository holds, and whether it decides here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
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

/// `team.ignore`: marks a team rule ignored, or clears the mark. The user's own call.
#[derive(Debug)]
pub struct TeamIgnore;

impl Method for TeamIgnore {
    const NAME: &'static str = "team.ignore";
    type Params = TeamIgnoreParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamIgnoreParams {
    pub spelling: String,
    pub tool: String,
    #[serde(default)]
    pub pattern: String,
    pub action: String,
    pub ignored: bool,
}

/// `team.bind`: creates an environment from a team template with folders the user picked.
#[derive(Debug)]
pub struct TeamBind;

impl Method for TeamBind {
    const NAME: &'static str = "team.bind";
    type Params = TeamBindParams;
    type Result = TeamBindResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamBindParams {
    pub template: String,
    /// The folder for each of the template's slot names. No path comes from the team repository.
    #[serde(default)]
    pub folders: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamBindResult {
    pub environment_id: String,
}

/// `team.push`: commits the user's team-scope values to the team repository.
#[derive(Debug)]
pub struct TeamPush;

impl Method for TeamPush {
    const NAME: &'static str = "team.push";
    type Params = TeamPushParams;
    type Result = TeamPushResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamPushParams {
    pub message: String,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamPushResult {
    pub diff: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub commit: Option<String>,
}
