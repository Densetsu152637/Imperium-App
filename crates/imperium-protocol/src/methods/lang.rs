//! Editor language services: checks, language servers and project trust (protocol 0.131).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

/// `projects.trust`: the desktop app's own call: trust a project folder.
#[derive(Debug)]
pub struct ProjectsTrust;

impl Method for ProjectsTrust {
    const NAME: &'static str = "projects.trust";
    type Params = ProjectTrustParams;
    type Result = Accepted;
}

/// `projects.untrust`: the desktop app's own call: stop trusting a project folder.
#[derive(Debug)]
pub struct ProjectsUntrust;

impl Method for ProjectsUntrust {
    const NAME: &'static str = "projects.untrust";
    type Params = ProjectTrustParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectTrustParams {
    pub path: String,
}

/// Names one file of a project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangFileParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub environment_id: Option<String>,
    pub path: String,
}

/// Names one project.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangProjectParams {
    /// The project folder.
    pub path: String,
}

/// `lang.check`: built-in syntax and schema checks of a text; starts no server.
#[derive(Debug)]
pub struct LangCheck;

impl Method for LangCheck {
    const NAME: &'static str = "lang.check";
    type Params = LangCheckParams;
    type Result = LangCheckResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangCheckParams {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangCheckResult {
    #[serde(default)]
    pub diagnostics: Vec<LangDiagnostic>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LangSeverity {
    #[default]
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangDiagnostic {
    /// From 0.
    #[ts(type = "number")]
    #[serde(default)]
    pub line: u64,
    #[ts(type = "number")]
    #[serde(default)]
    pub column: u64,
    #[ts(type = "number")]
    #[serde(default)]
    pub end_line: u64,
    #[ts(type = "number")]
    #[serde(default)]
    pub end_column: u64,
    pub severity: LangSeverity,
    /// Untrusted: shown as plain text.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub code: Option<String>,
}

/// `lang.open`: open a buffer with the file's language server, in a trusted project only.
#[derive(Debug)]
pub struct LangOpen;

impl Method for LangOpen {
    const NAME: &'static str = "lang.open";
    type Params = LangOpenParams;
    type Result = LangStatusResult;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangOpenParams {
    pub file: LangFileParams,
    pub text: String,
    #[ts(type = "number")]
    #[serde(default)]
    pub version: u64,
}

/// `lang.change`: the buffer's new text.
#[derive(Debug)]
pub struct LangChange;

impl Method for LangChange {
    const NAME: &'static str = "lang.change";
    type Params = LangOpenParams;
    type Result = Accepted;
}

/// `lang.did_save`: the file was saved.
#[derive(Debug)]
pub struct LangDidSave;

impl Method for LangDidSave {
    const NAME: &'static str = "lang.did_save";
    type Params = LangFileParams;
    type Result = Accepted;
}

/// `lang.close`: the buffer was closed.
#[derive(Debug)]
pub struct LangClose;

impl Method for LangClose {
    const NAME: &'static str = "lang.close";
    type Params = LangFileParams;
    type Result = Accepted;
}

/// `lang.status`: the project's servers, and why one is not running.
#[derive(Debug)]
pub struct LangStatus;

impl Method for LangStatus {
    const NAME: &'static str = "lang.status";
    type Params = LangProjectParams;
    type Result = LangStatusResult;
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum LangServerState {
    Running,
    Untrusted,
    Disabled,
    NotInstalled,
    NeedsApproval,
    Paused,
    #[default]
    Stopped,
    Unsupported,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangServerStatus {
    pub server: String,
    pub language: String,
    pub state: LangServerState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub tier: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangStatusResult {
    #[serde(default)]
    pub servers: Vec<LangServerStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub paused: Option<LangPaused>,
}

/// The notification carrying [`LangPaused`].
pub const LANG_PAUSED: &str = "lang.paused";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangChangedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diff: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub old_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub new_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub old_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub new_hash: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangPaused {
    pub project: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub files: Vec<LangChangedFile>,
}

/// `lang.resume`: the desktop app's own call: restart paused servers.
#[derive(Debug)]
pub struct LangResume;

impl Method for LangResume {
    const NAME: &'static str = "lang.resume";
    type Params = LangProjectParams;
    type Result = Accepted;
}

/// `lang.keep_paused`: leave the servers paused.
#[derive(Debug)]
pub struct LangKeepPaused;

impl Method for LangKeepPaused {
    const NAME: &'static str = "lang.keep_paused";
    type Params = LangProjectParams;
    type Result = Accepted;
}

/// `lang.approve_program`: the desktop app's own call: allow one project program.
#[derive(Debug)]
pub struct LangApproveProgram;

impl Method for LangApproveProgram {
    const NAME: &'static str = "lang.approve_program";
    type Params = LangApproveProgramParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangApproveProgramParams {
    pub project: String,
    pub program: String,
    /// What the dialog showed; a change asks again.
    pub hash: String,
}

/// `lang.set_build_code`: the desktop app's own call: whether a server may run the project's build code.
#[derive(Debug)]
pub struct LangSetBuildCode;

impl Method for LangSetBuildCode {
    const NAME: &'static str = "lang.set_build_code";
    type Params = LangSetBuildCodeParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangSetBuildCodeParams {
    pub project: String,
    pub server: String,
    #[serde(default)]
    pub enabled: bool,
}

/// `lang.consent`: the desktop app's own call: record the answer to a language-service question.
#[derive(Debug)]
pub struct LangConsent;

impl Method for LangConsent {
    const NAME: &'static str = "lang.consent";
    type Params = LangConsentParams;
    type Result = Accepted;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangConsentParams {
    pub project: String,
    pub server: String,
    #[serde(default)]
    pub allow: bool,
}

/// The notification carrying [`LangDiagnosticsEvent`].
pub const LANG_DIAGNOSTICS: &str = "lang.diagnostics";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangDiagnosticsEvent {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub version: Option<u64>,
    #[serde(default)]
    pub diagnostics: Vec<LangDiagnostic>,
    #[serde(default)]
    pub stale: bool,
    #[ts(type = "number")]
    #[serde(default)]
    pub dropped: u64,
}

/// The notification carrying [`LangShowDocument`].
pub const LANG_SHOW_DOCUMENT: &str = "lang.show_document";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangShowDocument {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub line: Option<u64>,
    #[serde(default)]
    pub take_focus: bool,
}

/// `lang.completion`: completions at a position.
#[derive(Debug)]
pub struct LangCompletion;

impl Method for LangCompletion {
    const NAME: &'static str = "lang.completion";
    type Params = LangPositionParams;
    type Result = LangResponse;
}

/// `lang.hover`: hover text at a position.
#[derive(Debug)]
pub struct LangHover;

impl Method for LangHover {
    const NAME: &'static str = "lang.hover";
    type Params = LangPositionParams;
    type Result = LangResponse;
}

/// `lang.actions`: code actions for a range.
#[derive(Debug)]
pub struct LangActions;

impl Method for LangActions {
    const NAME: &'static str = "lang.actions";
    type Params = LangPositionParams;
    type Result = LangResponse;
}

/// `lang.format`: format the buffer.
#[derive(Debug)]
pub struct LangFormat;

impl Method for LangFormat {
    const NAME: &'static str = "lang.format";
    type Params = LangPositionParams;
    type Result = LangResponse;
}

/// `lang.run_action`: run one offered action; edits are returned for review, never applied.
#[derive(Debug)]
pub struct LangRunAction;

impl Method for LangRunAction {
    const NAME: &'static str = "lang.run_action";
    type Params = LangRunActionParams;
    type Result = LangResponse;
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangPositionParams {
    pub file: LangFileParams,
    #[ts(type = "number")]
    #[serde(default)]
    pub line: u64,
    #[ts(type = "number")]
    #[serde(default)]
    pub column: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub end_line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "number | null")]
    pub end_column: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangRunActionParams {
    pub file: LangFileParams,
    /// The id of an offered action.
    pub action: String,
}

/// A server's answer. `result` is untrusted server data.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangResponse {
    #[serde(default)]
    #[ts(type = "unknown")]
    pub result: serde_json::Value,
    #[serde(default)]
    pub held_edits: Vec<LangFileEdit>,
    #[serde(default)]
    pub refused: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LangFileEdit {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_hash: Option<String>,
    /// The file's text with the edit applied.
    pub text: String,
    /// Offered unticked.
    #[serde(default)]
    pub harness_or_secret: bool,
}
