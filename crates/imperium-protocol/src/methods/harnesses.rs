//! Ratio harnesses (RatioHost stage 4): listing, checking and reading the packages a session can
//! run, read-only, and running a recorded turn again from its tape (stage 5). No method installs,
//! edits or deletes a package: those are files the user manages under `<config>/harnesses/`.
//! Selection is `session.create`'s `harness` and `session.control` `set_harness`. Added in
//! protocol 0.103.

use super::*;

/// The first protocol whose daemon has `harnesses.*`, `session.create` `harness`,
/// `session.control` `set_harness` and `SessionSummary.harness`.
pub const HARNESS_SELECTION_PROTOCOL: ProtocolVersion = ProtocolVersion {
    major: 0,
    minor: 103,
};

/// Whether a daemon speaking `protocol` has the harness selection surface.
pub fn selects_harnesses(protocol: ProtocolVersion) -> bool {
    protocol.major == HARNESS_SELECTION_PROTOCOL.major
        && protocol.minor >= HARNESS_SELECTION_PROTOCOL.minor
}

wire_default!(
    /// What a session's root agent runs: `{ name: "native" }`, or a pinned package.
    pub struct HarnessInfo {
        /// `native`, or the package's qualified name (`user:consul`).
        pub name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub version: Option<String>,
        /// The package's IR hash (hexadecimal), pinned at selection.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub hash: Option<String>,
        /// The closure hash (the package with everything it imports).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub closure_hash: Option<String>,
        /// `std`, `user`, `user (shipped)` or `project`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub source: Option<String>,
        /// The harness profile the selection named, when it named one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub profile: Option<String>,
    }
);

impl HarnessInfo {
    /// The native loop.
    pub fn native() -> HarnessInfo {
        HarnessInfo {
            name: "native".into(),
            ..HarnessInfo::default()
        }
    }

    /// The mode this harness is: chat for the native loop, code for any Ratio harness.
    pub fn mode(&self) -> SessionMode {
        if self.name == "native" {
            SessionMode::Chat
        } else {
            SessionMode::Code
        }
    }
}

/// The first protocol whose daemon has session modes: `session.create` `mode`, `session.control`
/// `set_mode` and `SessionSummary.mode`.
pub const SESSION_MODE_PROTOCOL: ProtocolVersion = ProtocolVersion {
    major: 0,
    minor: 120,
};

/// Whether a daemon speaking `protocol` has session modes.
pub fn has_session_modes(protocol: ProtocolVersion) -> bool {
    protocol.major == SESSION_MODE_PROTOCOL.major && protocol.minor >= SESSION_MODE_PROTOCOL.minor
}

wire_copy!(
    /// How a session's root agent runs (roadmap node MODE). **Chat** is the built-in `native`
    /// harness: the model's default behaviour, with every tool, MCP server, hook, skill, plugin and
    /// permission rule the session would otherwise have. **Code** is a Ratio harness driving the
    /// loop (`harness.select`, else `std:default`); it needs `ratio.enabled` in the user's own
    /// configuration. A session's mode is its harness seen from one side: `native` is chat, any
    /// other harness is code.
    #[serde(rename_all = "snake_case")]
    pub enum SessionMode {
        Chat,
        Code,
    }
);

impl SessionMode {
    /// The wire name: `chat` or `code`.
    pub fn as_str(self) -> &'static str {
        match self {
            SessionMode::Chat => "chat",
            SessionMode::Code => "code",
        }
    }
}

impl std::str::FromStr for SessionMode {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text.trim() {
            "chat" => Ok(SessionMode::Chat),
            "code" => Ok(SessionMode::Code),
            other => Err(format!("unknown mode {other:?}: use chat or code")),
        }
    }
}

method!(
    /// `harnesses.list`: every package a name can reach and every harness profile.
    pub HarnessesList("harnesses.list"): HarnessesListParams => HarnessesListResult
);

wire_default!(
    pub struct HarnessesListParams {}
);

wire_default!(
    pub struct HarnessesListResult {
        pub packages: Vec<HarnessPackage>,
        pub profiles: Vec<HarnessProfile>,
        /// `ratio.enabled` of the user's configuration: off, only `native` can be selected.
        pub enabled: bool,
        /// `harness.select`: what new sessions run (`native` when unset).
        pub select: String,
    }
);

wire!(
    /// One package `harnesses.list` shows.
    pub struct HarnessPackage {
        /// The qualified name (`std:default`, `user:consul`).
        pub name: String,
        #[serde(default)]
        pub version: Option<String>,
        /// `std`, `user` (the user's folder) or `user (shipped)`.
        pub source: String,
        /// The user's folder, for a package read from one.
        #[serde(default)]
        pub path: Option<String>,
        #[serde(default)]
        pub hash: Option<String>,
        #[serde(default)]
        pub closure_hash: Option<String>,
        /// Whether it has a `@turn` entry, so it can be a session's harness.
        pub has_turn: bool,
        /// Why it does not compile; such a package cannot be selected.
        #[serde(default)]
        pub diagnostics: Option<String>,
        /// Whether `harness.offered` lets a model name it.
        pub offered: bool,
        /// Whether it is the one its name runs: a shipped package the user's folder of the same
        /// name replaces is listed with `active: false`.
        pub active: bool,
    }
);

wire!(
    /// One harness profile `harnesses.list` shows.
    pub struct HarnessProfile {
        pub name: String,
        pub description: String,
        /// `native` or `ratio:<package>`.
        pub harness: String,
        /// `user`, `builtin`, `plugin:<name>` or `project`.
        pub origin: String,
        /// The keys of its `harness_settings` (never the values).
        #[serde(default)]
        pub settings: Vec<String>,
    }
);

method!(
    /// `harnesses.check`: compiles a package by name, profile or path and says what it is, or why
    /// it does not compile. Read-only; never runs anything.
    pub HarnessesCheck("harnesses.check"): HarnessesCheckParams => HarnessesCheckResult
);

wire!(
    pub struct HarnessesCheckParams {
        /// A profile, a package (`consul`, `user:consul`) or the absolute path of a `.ratio` file.
        pub harness: String,
        /// Also run the package's `test` blocks against Ratio's testing host (scripted: no model,
        /// tool or file is touched). The user's own call.
        #[serde(default)]
        pub test: bool,
        /// Look where this session looks: its folder's packages when the folder is trusted, and the
        /// plugins switched on for it. The user's own call.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub session_id: Option<String>,
    }
);

wire_default!(
    pub struct HarnessesCheckResult {
        /// With `test`: the tests' results, or why they did not run (`tests_error`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub tests: Option<HarnessTestReport>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub tests_error: Option<String>,
        pub ok: bool,
        /// What it resolved to, when it compiled.
        #[serde(default)]
        pub harness: Option<HarnessInfo>,
        pub has_turn: bool,
        /// The built-ins with effects it uses (imports included).
        #[serde(default)]
        pub effects: Vec<String>,
        /// The harnesses it declares with `tool`, which its model can call (imports included).
        #[serde(default)]
        pub tools: Vec<HarnessTool>,
        /// Why it did not resolve or compile.
        #[serde(default)]
        pub diagnostics: Option<String>,
        /// Notices of the selection (a plugin profile's settings that were ignored).
        #[serde(default)]
        pub notices: Vec<String>,
    }
);

wire!(
    /// A harness a package declares with `tool`, and what its closure (itself with everything it
    /// reaches) can do. It runs in a frame that never holds more than its caller's.
    pub struct HarnessTool {
        /// The name the model calls it by (`ratio__<package>__<tool>`).
        pub name: String,
        /// What the package says it does. The package author's words.
        pub description: String,
        /// The built-ins with effects its closure uses.
        pub effects: Vec<String>,
        /// The engine's tools its closure names. One it picks at run time is not among them.
        pub named_tools: Vec<String>,
    }
);

method!(
    /// `harnesses.source`: the source files of a package version, for the live harness view.
    /// Read-only.
    pub HarnessesSource("harnesses.source"): HarnessesSourceParams => HarnessesSourceResult
);

wire!(
    pub struct HarnessesSourceParams {
        /// A package (`std:default`, `user:consul`) or the absolute path of a `.ratio` file.
        pub harness: String,
    }
);

wire_default!(
    pub struct HarnessesSourceResult {
        pub harness: HarnessInfo,
        pub files: Vec<HarnessSourceFile>,
    }
);

wire!(
    pub struct HarnessSourceFile {
        /// The path in the package, `/`-separated.
        pub path: String,
        pub text: String,
    }
);

wire_default!(
    /// `--print-prompt --harness`: what the harness's `@turn` entry sees and pins.
    pub struct HarnessPromptPreview {
        pub harness: HarnessInfo,
        /// `replace` (the entry's `system`), `append` (its `system_append`) or `none`.
        pub main_system: String,
        /// The entry's own text: what replaces or follows the engine's assembled prompt.
        #[serde(default)]
        pub main_system_text: Option<String>,
        /// The built-in prompt texts the package uses, as its IR's `prompts` lines
        /// (`prompts "<builtin>" <sha256>`).
        #[serde(default)]
        pub prompts: Vec<String>,
        /// The package's fixed texts: its text constants and fixed prompt sections.
        #[serde(default)]
        pub constants: Vec<HarnessConstant>,
    }
);

wire!(
    pub struct HarnessConstant {
        /// `main.ratio::ROLE`, `main.ratio::greet.instruct[0]`.
        pub name: String,
        pub text: String,
    }
);

wire_default!(
    /// A package's `test` blocks, run (`harnesses.check` with `test`).
    pub struct HarnessTestReport {
        /// The test build's hash.
        pub build_hash: String,
        pub passed: u32,
        pub failed: u32,
        pub tests: Vec<HarnessTestResult>,
    }
);

wire!(
    pub struct HarnessTestResult {
        pub name: String,
        /// `passed`, `failed` or `error`.
        pub outcome: String,
        #[serde(default)]
        pub kind: Option<String>,
        #[serde(default)]
        pub message: Option<String>,
    }
);

/// The first protocol whose daemon has `harnesses.replay`.
pub const HARNESS_REPLAY_PROTOCOL: ProtocolVersion = EVAL_COMPLETE_PROTOCOL;

/// Whether a daemon speaking `protocol` replays a session's recorded harness turns.
pub fn replays_harness_turns(protocol: ProtocolVersion) -> bool {
    protocol.major == HARNESS_REPLAY_PROTOCOL.major
        && protocol.minor >= HARNESS_REPLAY_PROTOCOL.minor
}

method!(
    /// `harnesses.replay`: runs a recorded harness turn of a session again from its tape, with no
    /// live effect: no model is called, no tool runs, nobody is asked and the session does not
    /// change. The user's own call. Added in [`HARNESS_REPLAY_PROTOCOL`].
    pub HarnessesReplay("harnesses.replay"): HarnessesReplayParams => HarnessesReplayResult
);

wire!(
    pub struct HarnessesReplayParams {
        pub session_id: String,
        /// Which recorded harness turn of the session, from 1.
        pub turn: u32,
    }
);

wire_default!(
    pub struct HarnessesReplayResult {
        /// The pinned package that ran, then and now.
        pub harness: HarnessInfo,
        pub turn: u32,
        /// Whether the turn went as it was recorded, to its end.
        pub ok: bool,
        /// The entry's reply and its status; `null` when it raised. A reply labelled secret is its
        /// digest.
        #[serde(default)]
        pub reply: Option<String>,
        #[serde(default)]
        pub status: Option<String>,
        /// What the turn raised, or why the replay stopped.
        #[serde(default)]
        pub error: Option<String>,
        /// The effects the tape holds.
        #[ts(type = "number")]
        pub entries: u64,
        /// The effects that answered from it.
        #[ts(type = "number")]
        pub replayed: u64,
        /// The bodies the tape names by a digest only, because they are labelled secret.
        #[ts(type = "number")]
        pub redacted: u64,
        /// The key of the effect the replay stopped at.
        #[serde(default)]
        pub diverged: Vec<String>,
        /// The turn's scheduling events in order: keys and amounts, never a value.
        #[serde(default)]
        pub events: Vec<String>,
        /// Events left out after the first ones.
        #[serde(default)]
        #[ts(type = "number")]
        pub events_omitted: u64,
    }
);

method!(
    /// `harnesses.candidates`: the candidate versions models proposed for an environment.
    pub HarnessCandidates("harnesses.candidates"): HarnessCandidatesParams => HarnessCandidatesResult
);

wire_default!(
    pub struct HarnessCandidatesParams {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
    }
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum HarnessChangeKind {
        #[default]
        Overlay,
        Patch,
        Thought,
    }
);

wire_default!(
    pub struct HarnessCandidate {
        pub id: String,
        pub package: String,
        pub kind: HarnessChangeKind,
        pub base_hash: String,
        /// Model-written: untrusted.
        pub hypothesis: String,
        /// Model-written: untrusted.
        pub predicted_effect: String,
        #[serde(default)]
        pub evaluated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub improved: Option<bool>,
    }
);

wire_default!(
    pub struct HarnessCandidatesResult {
        #[serde(default)]
        pub candidates: Vec<HarnessCandidate>,
    }
);

method!(
    /// `harnesses.evaluate`: the user's own call: evaluate a candidate against its pinned suite.
    pub HarnessEvaluate("harnesses.evaluate"): HarnessCandidateRef => HarnessEvaluateResult
);

method!(
    /// `harnesses.evaluate_cancel`: stop an evaluation.
    pub HarnessEvaluateCancel("harnesses.evaluate_cancel"): HarnessCandidateRef => Accepted
);

wire_default!(
    pub struct HarnessCandidateRef {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        pub candidate: String,
    }
);

wire_default!(
    pub struct HarnessEvaluateResult {
        #[serde(default)]
        pub started: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub message: Option<String>,
    }
);

method!(
    /// `harnesses.evidence`: what the promotion dialog shows.
    pub HarnessEvidence("harnesses.evidence"): HarnessCandidateRef => HarnessEvidenceResult
);

wire_default!(
    pub struct HarnessScore {
        #[serde(default)]
        #[ts(type = "number")]
        pub passed: u64,
        #[serde(default)]
        #[ts(type = "number")]
        pub cases: u64,
        /// Interval bounds, in thousandths.
        #[serde(default)]
        #[ts(type = "number")]
        pub low_permille: u64,
        #[serde(default)]
        #[ts(type = "number")]
        pub high_permille: u64,
    }
);

wire_default!(
    pub struct HarnessEvidenceResult {
        pub candidate: HarnessCandidate,
        #[serde(default)]
        pub instructions_changed: bool,
        #[serde(default)]
        pub behavior_diff: Vec<String>,
        /// Untrusted: plain text.
        pub source_diff: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub baseline: Option<HarnessScore>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub result: Option<HarnessScore>,
        #[serde(default)]
        pub canary_passed: bool,
        #[serde(default)]
        #[ts(type = "number")]
        pub tokens: u64,
        #[serde(default)]
        #[ts(type = "number")]
        pub wall_ms: u64,
        /// Absent without evidence: promotion is refused.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub digest: Option<String>,
        /// Why it cannot be promoted.
        #[serde(default)]
        pub blocked: Vec<String>,
    }
);

method!(
    /// `harnesses.suite_import`: the user's own call: import and pin an evaluation suite.
    pub HarnessSuiteImport("harnesses.suite_import"): HarnessSuiteImportParams => HarnessSuite
);

wire_default!(
    pub struct HarnessSuiteImportParams {
        pub path: String,
    }
);

method!(
    /// `harnesses.suites`: the pinned suites.
    pub HarnessSuites("harnesses.suites"): HarnessSuitesParams => HarnessSuitesResult
);

wire_default!(
    pub struct HarnessSuitesParams {}
);

wire_default!(
    pub struct HarnessSuite {
        pub package: String,
        pub source: String,
        pub suite_sha256: String,
        pub split_sha256: String,
        pub canary_sha256: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub visible_cases: u64,
        #[serde(default)]
        #[ts(type = "number")]
        pub held_out_cases: u64,
    }
);

wire_default!(
    pub struct HarnessSuitesResult {
        #[serde(default)]
        pub suites: Vec<HarnessSuite>,
    }
);

method!(
    /// `harnesses.promote_challenge`: the desktop app's own call: a single-use challenge for the native dialog.
    pub HarnessPromoteChallenge("harnesses.promote_challenge"): HarnessPromoteChallengeParams => HarnessPromoteChallengeResult
);

wire_default!(
    pub struct HarnessPromoteChallengeParams {
        pub candidate: HarnessCandidateRef,
        /// Grant a standing range instead of a promotion.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub range: Option<HarnessRange>,
    }
);

wire_default!(
    pub struct HarnessPromoteChallengeResult {
        pub challenge: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub expires_ms: u64,
        pub package: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub version: u64,
        pub closure_hash: String,
        pub evidence_digest: String,
        #[serde(default)]
        pub instructions_changed: bool,
    }
);

method!(
    /// `harnesses.promote`: the desktop app's own call: promote, after the user confirmed.
    pub HarnessPromote("harnesses.promote"): HarnessPromoteParams => HarnessPromotion
);

wire_default!(
    pub struct HarnessPromoteParams {
        pub candidate: HarnessCandidateRef,
        pub challenge: String,
    }
);

method!(
    /// `harnesses.revert`: go back to the previous version.
    pub HarnessRevert("harnesses.revert"): HarnessRevertParams => Accepted
);

wire_default!(
    pub struct HarnessRevertParams {
        pub package: String,
    }
);

method!(
    /// `harnesses.promotions`: promotions, standing ranges and canaried changes.
    pub HarnessPromotions("harnesses.promotions"): HarnessPromotionsParams => HarnessPromotionsResult
);

wire_default!(
    pub struct HarnessPromotionsParams {}
);

wire_default!(
    pub struct HarnessPromotion {
        pub package: String,
        #[serde(default)]
        #[ts(type = "number")]
        pub version: u64,
        pub kind: HarnessChangeKind,
        pub closure_hash: String,
        pub author_model: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null", optional)]
        pub previous_version: Option<u64>,
        #[serde(default)]
        #[ts(type = "number")]
        pub at_ms: u64,
    }
);

wire_default!(
    pub struct HarnessRange {
        pub package: String,
        pub knob: String,
        /// The allowed values; numbers as text.
        #[serde(default)]
        pub values: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(type = "number | null", optional)]
        pub expires_ms: Option<u64>,
    }
);

wire_default!(
    pub struct HarnessCanaried {
        pub package: String,
        pub knob: String,
        pub value: String,
        pub session_id: String,
        #[serde(default)]
        pub reverted: bool,
        #[serde(default)]
        #[ts(type = "number")]
        pub at_ms: u64,
    }
);

wire_default!(
    pub struct HarnessPromotionsResult {
        #[serde(default)]
        pub promotions: Vec<HarnessPromotion>,
        #[serde(default)]
        pub ranges: Vec<HarnessRange>,
        #[serde(default)]
        pub canaried: Vec<HarnessCanaried>,
    }
);

method!(
    /// `harnesses.range_grant`: the desktop app's own call: grant a standing range, after the user confirmed.
    pub HarnessRangeGrant("harnesses.range_grant"): HarnessRangeGrantParams => Accepted
);

wire_default!(
    pub struct HarnessRangeGrantParams {
        pub candidate: HarnessCandidateRef,
        pub range: HarnessRange,
        pub challenge: String,
    }
);

method!(
    /// `harnesses.range_revoke`: revoke a standing range at once.
    pub HarnessRangeRevoke("harnesses.range_revoke"): HarnessRangeRevokeParams => Accepted
);

wire_default!(
    pub struct HarnessRangeRevokeParams {
        pub package: String,
        pub knob: String,
    }
);
