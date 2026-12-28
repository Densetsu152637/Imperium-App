//! Editor language services: checks, language servers and project trust (protocol 0.131).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::*;

method!(
    /// `projects.trust`: the desktop app's own call: trust a project folder.
    pub ProjectsTrust("projects.trust"): ProjectTrustParams => Accepted
);

method!(
    /// `projects.untrust`: the desktop app's own call: stop trusting a project folder.
    pub ProjectsUntrust("projects.untrust"): ProjectTrustParams => Accepted
);

wire_default!(
    pub struct ProjectTrustParams {
        pub path: String,
    }
);

wire_default!(
    /// Names one file of a project.
    pub struct LangFileParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        pub path: String,
    }
);

wire_default!(
    /// Names one project.
    pub struct LangProjectParams {
        /// The project folder.
        pub path: String,
    }
);

method!(
    /// `lang.check`: built-in syntax and schema checks of a text; starts no server.
    pub LangCheck("lang.check"): LangCheckParams => LangCheckResult
);

wire_default!(
    pub struct LangCheckParams {
        pub path: String,
        pub text: String,
    }
);

wire_default!(
    pub struct LangCheckResult {
        #[serde(default)]
        pub diagnostics: Vec<LangDiagnostic>,
    }
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum LangSeverity {
        #[default]
        Error,
        Warning,
        Info,
        Hint,
    }
);

wire_default!(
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
);

method!(
    /// `lang.open`: open a buffer with the file's language server, in a trusted project only.
    pub LangOpen("lang.open"): LangOpenParams => LangStatusResult
);

wire_default!(
    pub struct LangOpenParams {
        pub file: LangFileParams,
        pub text: String,
        #[ts(type = "number")]
        #[serde(default)]
        pub version: u64,
    }
);

method!(
    /// `lang.change`: the buffer's new text.
    pub LangChange("lang.change"): LangOpenParams => Accepted
);

method!(
    /// `lang.did_save`: the file was saved.
    pub LangDidSave("lang.did_save"): LangFileParams => Accepted
);

method!(
    /// `lang.close`: the buffer was closed.
    pub LangClose("lang.close"): LangFileParams => Accepted
);

method!(
    /// `lang.status`: the project's servers, and why one is not running.
    pub LangStatus("lang.status"): LangProjectParams => LangStatusResult
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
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
);

wire_default!(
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
);

wire_default!(
    pub struct LangStatusResult {
        #[serde(default)]
        pub servers: Vec<LangServerStatus>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub paused: Option<LangPaused>,
    }
);

/// The notification carrying [`LangPaused`].
pub const LANG_PAUSED: &str = "lang.paused";

wire_default!(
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
);

wire_default!(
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
);

method!(
    /// `lang.resume`: the desktop app's own call: restart paused servers.
    pub LangResume("lang.resume"): LangProjectParams => Accepted
);

method!(
    /// `lang.keep_paused`: leave the servers paused.
    pub LangKeepPaused("lang.keep_paused"): LangProjectParams => Accepted
);

method!(
    /// `lang.approve_program`: the desktop app's own call: allow one project program.
    pub LangApproveProgram("lang.approve_program"): LangApproveProgramParams => Accepted
);

wire_default!(
    pub struct LangApproveProgramParams {
        pub project: String,
        pub program: String,
        /// What the dialog showed; a change asks again.
        pub hash: String,
    }
);

method!(
    /// `lang.set_build_code`: the desktop app's own call: whether a server may run the project's build code.
    pub LangSetBuildCode("lang.set_build_code"): LangSetBuildCodeParams => Accepted
);

wire_default!(
    pub struct LangSetBuildCodeParams {
        pub project: String,
        pub server: String,
        #[serde(default)]
        pub enabled: bool,
    }
);

method!(
    /// `lang.consent`: the desktop app's own call: record the answer to a language-service question.
    pub LangConsent("lang.consent"): LangConsentParams => Accepted
);

wire_default!(
    pub struct LangConsentParams {
        pub project: String,
        pub server: String,
        #[serde(default)]
        pub allow: bool,
    }
);

/// The notification carrying [`LangDiagnosticsEvent`].
pub const LANG_DIAGNOSTICS: &str = "lang.diagnostics";

wire_default!(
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
);

/// The notification carrying [`LangShowDocument`].
pub const LANG_SHOW_DOCUMENT: &str = "lang.show_document";

wire_default!(
    pub struct LangShowDocument {
        pub path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null")]
        pub line: Option<u64>,
        #[serde(default)]
        pub take_focus: bool,
    }
);

method!(
    /// `lang.completion`: completions at a position.
    pub LangCompletion("lang.completion"): LangPositionParams => LangResponse
);

method!(
    /// `lang.hover`: hover text at a position.
    pub LangHover("lang.hover"): LangPositionParams => LangResponse
);

method!(
    /// `lang.actions`: code actions for a range.
    pub LangActions("lang.actions"): LangPositionParams => LangResponse
);

method!(
    /// `lang.format`: format the buffer.
    pub LangFormat("lang.format"): LangPositionParams => LangResponse
);

method!(
    /// `lang.run_action`: run one offered action; edits are returned for review, never applied.
    pub LangRunAction("lang.run_action"): LangRunActionParams => LangResponse
);

wire_default!(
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
);

wire_default!(
    pub struct LangRunActionParams {
        pub file: LangFileParams,
        /// The id of an offered action.
        pub action: String,
    }
);

wire_float!(
    /// A server's answer. `result` is untrusted server data.
    #[derive(Default)]
    pub struct LangResponse {
        #[serde(default)]
        #[ts(type = "unknown")]
        pub result: serde_json::Value,
        #[serde(default)]
        pub held_edits: Vec<LangFileEdit>,
        #[serde(default)]
        pub refused: Vec<String>,
    }
);

wire_default!(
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
);
