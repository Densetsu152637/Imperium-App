//! Evaluation runs: sessions the `imperium run` command makes through the daemon with a harness
//! variant, recorded subagents, its own root model and unattended permission handling
//! (docs/03-agent-engine.md#running-evals-through-the-harness-implemented).
//!
//! These methods are not part of the desktop app's protocol, so they have no generated
//! TypeScript types. Only a client that is not a paired phone and says it is `imperium-cli` in
//! the handshake may call them.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::{Method, SessionCreateResult};

/// What a client says about itself in the handshake when it is the `imperium` command.
pub const EVAL_CLIENT: &str = "imperium-cli";

/// `session.eval_create`: starts an evaluation session. It works in an environment or folder
/// like `session.create` and has the user's permission rules, grants, isolation tier and
/// protected folders, but none of the user's models, memory, skills, hooks, MCP servers or
/// project instructions: the root agent has the engine's own tools and the web tools (search
/// answers with an error), and its model is `options.model`. The session is not remembered, so
/// it does not continue after a restart. Its events follow on the connection like a session's
/// from `session.create`; permission requests and questions are answered by the daemon.
#[derive(Debug)]
pub struct SessionEvalCreate;

impl Method for SessionEvalCreate {
    const NAME: &'static str = "session.eval_create";
    type Params = SessionEvalCreateParams;
    type Result = SessionCreateResult;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionEvalCreateParams {
    #[serde(default)]
    pub environment_id: Option<String>,
    /// A folder to work in, as for `session.create`.
    #[serde(default)]
    pub project_dir: Option<String>,
    pub options: EvalOptions,
    /// A test suite to run, by file path. This and the three fields below are declared for
    /// suite evaluation; a daemon that does not carry it out refuses a request that sets one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    /// A report to compare the suite's with, by file path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    /// A folder to keep the suite's run tapes in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_tapes: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_wall: bool,
}

/// `session.eval_result`: what an evaluation session's model calls, subagent answers and
/// ceilings recorded so far.
#[derive(Debug)]
pub struct SessionEvalResult;

impl Method for SessionEvalResult {
    const NAME: &'static str = "session.eval_result";
    type Params = SessionEvalResultParams;
    type Result = EvalResult;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEvalResultParams {
    pub session_id: String,
}

/// `session.prompt_preview`: the system prompt and tool schemas a run with these options would
/// send first, from the same code that starts the session, with no model called.
#[derive(Debug)]
pub struct SessionPromptPreview;

impl Method for SessionPromptPreview {
    const NAME: &'static str = "session.prompt_preview";
    type Params = SessionEvalCreateParams;
    type Result = PromptPreview;
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PromptPreview {
    /// The variant's `config_hash`.
    pub variant_config_hash: String,
    /// `sha256:` over the system prompt (the working folder as `{workspace}`) and the tools.
    pub prompt_hash: String,
    pub system_prompt: String,
    /// The tools in the Chat Completions `tools` shape.
    pub tools: Vec<serde_json::Value>,
    /// Variant edits that found nothing to change.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// With reactive tool loading on: the tools outside the list, with their full schemas as
    /// `tool_search` returns them (`name`, `description`, `parameters`), after the variant's
    /// edits. Empty with loading off.
    #[serde(default)]
    pub deferred_tools: Vec<serde_json::Value>,
    /// How tools are offered (the mode, the core and the deferred names).
    #[serde(default)]
    pub tool_loading: Option<EvalToolLoading>,
    /// With `options.harness` (`--print-prompt --harness`, 0.103): the harness's entry, its
    /// pinned identity and texts; `system_prompt` is then the main conversation's prompt as the
    /// entry sees it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<super::HarnessPromptPreview>,
}

/// Everything an evaluation session is set up with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalOptions {
    pub model: EvalModel,
    /// The harness variant, resolved by the client; the daemon validates it.
    #[serde(default)]
    pub variant: EvalVariant,
    /// Answer subagents from these recordings instead of running them.
    #[serde(default)]
    pub replay: Option<Vec<EvalReply>>,
    /// Run this named agent file (`agents/<name>.md`) as the root agent. A file that lists
    /// `tools` with nothing in the list runs with no tools at all.
    #[serde(default)]
    pub agent: Option<String>,
    /// How tool calls are checked (`plan`, `ask`, `default`, `accept_edits`, `full`); `default`
    /// when unset. `auto` is refused: it asks a classifier model.
    #[serde(default)]
    pub permission_mode: Option<String>,
    /// Allow rules for this run alone (`imperium run --allow`), in the grammar of
    /// `permissions.allow`. They decide only inside the throwaway sandbox, and only the user's
    /// own process may send them; a daemon that does not know the field allows less.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    /// Stop before the next model call once this much has been spent (needs prices).
    #[serde(default)]
    pub cost_ceiling_usd: Option<f64>,
    /// Stop before the next model call once this many tokens have been used.
    #[serde(default)]
    pub token_ceiling: Option<u64>,
    /// The daemon stops the session after this many seconds and deletes it shortly after, so a
    /// client that vanishes leaves nothing running.
    #[serde(default)]
    pub timeout_s: Option<u64>,
    /// Where the run's commands may run (`imperium run --sandbox`); `auto` when unset. A
    /// headless run never runs a command on this machine: with no throwaway sandbox, every
    /// command is refused, and `require` refuses the run itself before the first model call.
    #[serde(default)]
    pub sandbox: EvalSandboxMode,
    /// How the throwaway sandbox is made and what happens to its changes
    /// (`imperium run --sandbox-*`). Added in [`EVAL_SANDBOX_RUN_PROTOCOL`]; an older daemon
    /// ignores it, so the CLI refuses any of it there.
    #[serde(default, skip_serializing_if = "EvalSandboxOptions::is_default")]
    pub sandbox_options: EvalSandboxOptions,
    /// The Ratio harness the root agent's turns run instead of the native loop
    /// (`imperium run --harness`): a package (`consul`, `user:consul`,
    /// `std:default`) or the path of a `.ratio` file. Unset, the native loop runs. Refused when
    /// the user's own configuration sets `ratio.enabled = false`. Added in protocol 0.79; an
    /// older daemon ignores it.
    #[serde(default)]
    #[serde(rename = "profile", alias = "harness")]
    pub harness: Option<String>,
    /// The run's mode (`imperium run --mode`): `chat` runs the native loop, `code` the harness
    /// `harness` names, else the user's code harness (`harness.select`, else `std:default`).
    /// Unset, the environment's default decides (chat in Home and when no environment is sent,
    /// code in a custom one while `ratio.enabled` allows; a default that cannot run falls back
    /// to chat), unless `harness` names one. With `harness` the two must agree. Added in 0.120; an older daemon ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<super::SessionMode>,
    /// Model names a harness uses, each resolved to the run's own endpoint
    /// (`imperium run --model-alias <name>=<target>`): `root` (the run's model) or
    /// `<base url>#<model id>` with the run's own base URL (another model there). Anything else is
    /// refused: an alias never reaches the user's catalogue or another endpoint. Added in 0.79.
    #[serde(default)]
    pub model_aliases: Vec<EvalModelAlias>,
    /// Record the harness's turn on a tape, or replay it from one (`imperium run --ratio-tape`).
    /// Needs `harness`. Added in 0.80; an older daemon ignores
    /// it, so the CLI refuses one.
    #[serde(default)]
    pub ratio_tape: Option<EvalRatioTape>,
    /// Plugin folders whose skills the session has (`imperium run --plugin-dir`), each a plugin
    /// or a folder of plugins, as absolute paths: only their skills, none of their hooks,
    /// commands, agents or servers, and none of the user's own skills. The task can then invoke
    /// one as `/<plugin>:<skill>`. Added in 0.87; an older daemon ignores it, so the CLI refuses
    /// one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_dirs: Vec<String>,
    /// Absolute path to one explicitly supplied, trusted local workflow pack for this evaluation.
    /// Added in 0.117; the CLI refuses older daemons when the path is supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_pack_dir: Option<String>,
    /// The harness every subagent of the run starts with (`imperium run --subagent-harness`): a
    /// profile, a package, a `.ratio` file or `native`. A harness that the call or an agent file
    /// names still wins, unless `force_subagent_harness`. Added in [`EVAL_COMPLETE_PROTOCOL`],
    /// with that field; the CLI refuses an older daemon when either is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "subagent_profile", alias = "subagent_harness")]
    pub subagent_harness: Option<String>,
    /// `subagent_harness` replaces the harness a call or an agent file names, too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[serde(rename = "force_subagent_profile", alias = "force_subagent_harness")]
    pub force_subagent_harness: bool,
}

/// `--ratio-tape`: what the harness's turn does with a tape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalRatioTape {
    pub mode: EvalTapeMode,
    /// The tape to replay, as Ratio recorded it (the CLI checks its file first).
    #[serde(default)]
    pub tape: Option<String>,
}

/// What `--ratio-tape-mode` says. `Lenient` and `Full` were added in [`EVAL_COMPLETE_PROTOCOL`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalTapeMode {
    /// Every effect of the turn is recorded, and the tape returned in the result.
    Record,
    /// Every effect is answered from the tape and checked against it: no model is called.
    Replay,
    /// As `Replay`, but an effect whose request differs from the tape's is made live, and its key
    /// is listed in the result ([`EvalTapeReport::diverged`]).
    Lenient,
    /// As `Record`, with a digest-only entry for every output-only effect, which a replay checks.
    Full,
}

impl EvalTapeMode {
    /// Whether the turn writes a tape, which the result then carries.
    pub fn records(self) -> bool {
        matches!(self, EvalTapeMode::Record | EvalTapeMode::Full)
    }
}

/// `--model-alias <name>=<target>` (see [`EvalOptions::model_aliases`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalModelAlias {
    pub name: String,
    pub target: String,
}

/// What a run's Ratio harness was and how its turn ended (protocol 0.79).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalHarness {
    /// The package's qualified name (`user:consul`).
    pub name: String,
    pub version: Option<String>,
    /// The package's IR hash and closure hash, in hexadecimal.
    pub hash: String,
    pub closure_hash: String,
    /// Where it came from: `std`, `user (shipped)`, `user` or `project`.
    pub source: String,
    /// The `@turn` entry's reply and its status; `None` when it raised.
    pub reply: Option<String>,
    pub status: Option<String>,
    /// The raised error's kind and message, when it raised.
    pub error: Option<String>,
    /// What it recorded with `eval.metric` and `eval.label`.
    #[serde(default)]
    pub metrics: Vec<EvalMetric>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// The turn's tape, when it was recorded (`--ratio-tape` in record mode; 0.80).
    #[serde(default)]
    pub tape: Option<String>,
    /// The versions a tape is bound to: the `ratio-lang` library, its IR and its tape format.
    #[serde(default)]
    pub ratio_version: Option<String>,
    #[serde(default)]
    pub ir_version: Option<u32>,
    #[serde(default)]
    pub tape_version: Option<u32>,
    /// What it recorded with `eval.score` and `eval.expect`. This field and the ones after it
    /// were added in [`EVAL_COMPLETE_PROTOCOL`].
    #[serde(default)]
    pub scores: Vec<EvalScore>,
    #[serde(default)]
    pub expectations: Vec<EvalExpectation>,
    /// Every trust site the package can reach, whatever `ratio.trust` said of them.
    #[serde(default)]
    pub trust_sites: Vec<EvalTrustSite>,
    /// The package versions written during the run: none until harnesses can be authored.
    #[serde(default)]
    pub authored: Vec<String>,
    /// What the turn did with its tape.
    #[serde(default)]
    pub tape_report: Option<EvalTapeReport>,
}

/// One `eval.score` a harness gave its own result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalScore {
    pub name: String,
    /// From 0 to 1.
    pub value: f64,
    #[serde(default)]
    pub reason: Option<String>,
}

/// One `eval.expect` a harness made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalExpectation {
    pub name: String,
    pub passed: bool,
}

/// A place where a package turns untrusted text into trusted text, or removes a secrecy label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalTrustSite {
    pub package: String,
    pub file: String,
    pub line: u32,
    /// `trust`, `as_task` or `declassify`.
    pub kind: String,
    /// The reason the package gives, when it is fixed text.
    #[serde(default)]
    pub reason: Option<String>,
}

/// What a harness's turn did with its tape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalTapeReport {
    pub mode: String,
    /// The effects the tape holds, and how many of them answered this turn.
    pub entries: u64,
    pub replayed: u64,
    /// The keys of the effects the tape did not answer.
    pub diverged: Vec<String>,
    /// The bodies the tape names by a digest only, because they are labelled secret.
    pub redacted: u64,
}

/// The harness a run chose for its subagents (`--subagent-harness`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSubagentHarness {
    /// The package it is, or `native`.
    pub harness: super::HarnessInfo,
    /// It replaced the harnesses calls and agent files named, too.
    pub forced: bool,
}

/// One `eval.metric` a harness recorded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalMetric {
    pub name: String,
    pub value: f64,
    #[serde(default)]
    pub tags: BTreeMap<String, String>,
}

/// `imperium run --sandbox`: whether a run needs the throwaway sandbox its commands run in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalSandboxMode {
    /// Commands run in the throwaway sandbox when there is one; otherwise they are refused.
    #[default]
    Auto,
    /// No throwaway sandbox refuses the run, before the first model call.
    Require,
    /// No sandbox is made and every command is refused (a plan-only run).
    None,
}

/// `imperium run --sandbox-*`: how a run's throwaway sandbox is made and what happens to the
/// changes in its copy. Every field narrows or names something; none widens what a command may
/// reach beyond the run's copy, the system's program folders and the grants named here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSandboxOptions {
    /// `--sandbox-apply`: write the copy's changes back onto the workspace at the end.
    #[serde(default)]
    pub apply: bool,
    /// `--sandbox-network on`: share the host's network whole (off by default).
    #[serde(default)]
    pub network: bool,
    /// `--sandbox-read`: read-only grants for a tool chain; floored paths are refused.
    #[serde(default)]
    pub read: Vec<String>,
    /// `--sandbox-env`: variables passed through, with the client's values; secret-shaped
    /// names are refused.
    #[serde(default)]
    pub env: Vec<EvalSandboxEnv>,
    /// `--sandbox-exclude`: globs left out of the copy.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// `--sandbox-include-secret`: files the secret patterns would leave out, copied anyway.
    #[serde(default)]
    pub include_secret: Vec<String>,
    /// `--sandbox-max-copy-mb`: a larger workspace is refused before any model call (2048).
    #[serde(default)]
    pub max_copy_mb: Option<u64>,
    /// `--sandbox-disk-mb`: how far the run folder may grow past the copy (4096).
    #[serde(default)]
    pub disk_mb: Option<u64>,
}

impl EvalSandboxOptions {
    /// Nothing asked beyond the defaults.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// One `--sandbox-env` variable and the client's value of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSandboxEnv {
    pub name: String,
    pub value: String,
}

/// Where an evaluation session's commands run: the `sandbox` block of a run's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSandbox {
    pub mode: EvalSandboxMode,
    /// A throwaway sandbox runs the commands. When `false`, every command is refused.
    pub available: bool,
    /// The sandbox's backend (`bwrap`, `seatbelt`, `appcontainer`, `container`) when there is
    /// one.
    pub backend: Option<String>,
    /// Why there is none, such as `bubblewrap missing`.
    pub reason: Option<String>,
    /// The backend's version, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_version: Option<String>,
    /// The commands could reach the network.
    #[serde(default)]
    pub network: bool,
    /// What the copy took (none without a sandbox).
    #[serde(default)]
    pub copy_bytes: u64,
    #[serde(default)]
    pub copy_files: u64,
    /// Paths left out of the copy, with why (`secret_pattern`, `exclude_glob`).
    #[serde(default)]
    pub excluded: Vec<EvalSandboxPath>,
    /// The SHA-256 of the copy's final manifest (one line per file, sorted), once the run has
    /// ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
    /// Every path the run added, modified or deleted in its copy.
    #[serde(default)]
    pub changes: Vec<EvalSandboxChange>,
    /// Paths never applied to the host (links, `.git/`, the floor's paths, bad names, size).
    #[serde(default)]
    pub refused: Vec<EvalSandboxPath>,
    /// The changes were written back (`--sandbox-apply`).
    #[serde(default)]
    pub applied: bool,
    /// Host paths left alone because they changed during the run or cannot take the change.
    #[serde(default)]
    pub conflicts: Vec<EvalSandboxPath>,
    /// A limit of the run folder that ended the run (`disk`).
    #[serde(default)]
    pub limited: Vec<EvalSandboxLimit>,
    /// Why the changes could not be read back, when they could not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl EvalSandbox {
    /// A run whose commands have no sandbox, and why.
    pub fn unavailable(mode: EvalSandboxMode, reason: impl Into<String>) -> Self {
        Self {
            mode,
            available: false,
            backend: None,
            reason: Some(reason.into()),
            backend_version: None,
            network: false,
            copy_bytes: 0,
            copy_files: 0,
            excluded: Vec::new(),
            manifest_sha256: None,
            changes: Vec::new(),
            refused: Vec::new(),
            applied: false,
            conflicts: Vec::new(),
            limited: Vec::new(),
            error: None,
        }
    }
}

/// A path and why it was left out, refused or left alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSandboxPath {
    pub path: String,
    pub reason: String,
}

/// One path a run changed in its copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSandboxChange {
    pub path: String,
    /// `added`, `modified` or `deleted`.
    pub status: String,
    /// The copy's file's SHA-256 (none for a deletion or a link).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub bytes: u64,
}

/// A limit of the run that was reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSandboxLimit {
    /// `disk`.
    pub limit: String,
    pub value_bytes: u64,
}

/// `data.exit_reason` of the `session.eval_create` error that refuses a run with
/// `sandbox: require` and no throwaway sandbox; `data.sandbox` is its [`EvalSandbox`].
pub const SANDBOX_UNAVAILABLE: &str = "sandbox_unavailable";

/// The first protocol version whose daemon reads `EvalOptions.sandbox` and keeps an evaluation
/// session's commands off the host. An older daemon drops the field unread and runs commands on
/// the host, so `imperium run` refuses one. A renumber of that protocol version changes only
/// this constant.
pub const EVAL_SANDBOX_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 77,
};

/// The first protocol whose daemon runs an evaluation's commands in a throwaway sandbox and
/// reads `EvalOptions::sandbox_options`: an older one drops the options unread (it would neither
/// apply the changes nor honour a grant), so the CLI refuses any of them there.
pub const EVAL_SANDBOX_RUN_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 119,
};

/// Whether a daemon speaking `protocol` runs an evaluation's commands in a throwaway sandbox.
pub fn runs_eval_sandboxes(protocol: crate::ProtocolVersion) -> bool {
    protocol.major == EVAL_SANDBOX_RUN_PROTOCOL.major
        && protocol.minor >= EVAL_SANDBOX_RUN_PROTOCOL.minor
}

/// The first protocol whose daemon reads `EvalOptions::harness` and `model_aliases`: an older one
/// drops them unread and runs the native loop, which a run would score as the harness's.
pub const EVAL_HARNESS_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 79,
};

/// The first protocol whose daemon reads `EvalOptions::ratio_tape`.
pub const EVAL_TAPE_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 80,
};

/// Whether a daemon speaking `protocol` records and replays an evaluation's Ratio tape.
pub fn records_eval_tapes(protocol: crate::ProtocolVersion) -> bool {
    protocol.major == EVAL_TAPE_PROTOCOL.major && protocol.minor >= EVAL_TAPE_PROTOCOL.minor
}

/// The first protocol whose daemon reads `EvalOptions::subagent_harness` and the tape modes
/// `lenient` and `full`, and takes `ratio.*` loop flags.
pub const EVAL_COMPLETE_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 124,
};

/// Whether a daemon speaking `protocol` has the complete harness evaluation options
/// ([`EVAL_COMPLETE_PROTOCOL`]).
pub fn completes_eval_harnesses(protocol: crate::ProtocolVersion) -> bool {
    protocol.major == EVAL_COMPLETE_PROTOCOL.major && protocol.minor >= EVAL_COMPLETE_PROTOCOL.minor
}

/// The first protocol whose daemon reads `EvalOptions::plugin_dirs`.
pub const EVAL_PLUGIN_DIRS_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 87,
};

/// Whether a daemon speaking `protocol` gives an evaluation session its plugin folders' skills.
pub fn reads_eval_plugin_dirs(protocol: crate::ProtocolVersion) -> bool {
    protocol.major == EVAL_PLUGIN_DIRS_PROTOCOL.major
        && protocol.minor >= EVAL_PLUGIN_DIRS_PROTOCOL.minor
}

/// The first protocol whose daemon reads `EvalOptions::workflow_pack_dir`.
pub const EVAL_WORKFLOW_PACK_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 117,
};

/// Whether a daemon speaking `protocol` reads an evaluation's explicit workflow pack path.
pub fn reads_eval_workflow_pack_dir(protocol: crate::ProtocolVersion) -> bool {
    protocol.major == EVAL_WORKFLOW_PACK_PROTOCOL.major
        && protocol.minor >= EVAL_WORKFLOW_PACK_PROTOCOL.minor
}

/// Whether a daemon speaking `protocol` runs an evaluation's Ratio harness.
pub fn runs_eval_harnesses(protocol: crate::ProtocolVersion) -> bool {
    protocol.major == EVAL_HARNESS_PROTOCOL.major && protocol.minor >= EVAL_HARNESS_PROTOCOL.minor
}

/// Whether a daemon speaking `protocol` keeps an evaluation session's commands off the host.
pub fn keeps_eval_commands_off_the_host(protocol: crate::ProtocolVersion) -> bool {
    protocol.major == EVAL_SANDBOX_PROTOCOL.major && protocol.minor >= EVAL_SANDBOX_PROTOCOL.minor
}

/// The root model of an evaluation session: any OpenAI-compatible endpoint, set per session
/// without touching the daemon's configuration.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalModel {
    pub base_url: String,
    pub model_id: String,
    /// Sent to the endpoint as a bearer token; never recorded or returned.
    #[serde(default)]
    pub api_key: Option<String>,
    /// An object merged into every request as `chat_template_kwargs`.
    #[serde(default)]
    pub chat_template_kwargs: Option<serde_json::Value>,
    /// The model runs on this machine: harness aids set to `auto` count as on.
    #[serde(default)]
    pub local: bool,
    /// The reasoning effort (`low`, `medium`, `high`, `max`).
    #[serde(default)]
    pub effort: Option<String>,
    /// The context window in tokens.
    #[serde(default)]
    pub context_tokens: Option<u64>,
    /// US dollars per million prompt and completion tokens, for the cost ledger.
    #[serde(default)]
    pub price_in: Option<f64>,
    #[serde(default)]
    pub price_out: Option<f64>,
}

impl fmt::Debug for EvalModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EvalModel")
            .field("base_url", &self.base_url)
            .field("model_id", &self.model_id)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("local", &self.local)
            .finish_non_exhaustive()
    }
}

/// A harness variant: edits to what the root agent is given, and loop flags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalVariant {
    pub id: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The file it came from, when it came from one.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub prompt: PromptEdits,
    #[serde(default)]
    pub tools: ToolEdits,
    /// Loop flags as text: `max_steps`, `effort`, `auto_compact`, `auto_compact_at`,
    /// `knowledge`, `attended`, `harness`, `tool_loading`.
    #[serde(default)]
    pub flags: BTreeMap<String, String>,
    /// Text appended to the system prompt after the variant's own edits.
    #[serde(default)]
    pub overlay: Option<String>,
}

/// Edits to the root agent's system prompt, applied in this order: `replace`, `remove`,
/// `prepend`, `append`. The text may use `{context_tokens}` and `{context_k}`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptEdits {
    /// Text put before the base prompt, as its own paragraph.
    #[serde(default)]
    pub prepend: Option<String>,
    /// Text put after the base prompt, as its own paragraph.
    #[serde(default)]
    pub append: Option<String>,
    /// Each entry drops every paragraph (text between blank lines) that contains it, except the
    /// base paragraph.
    #[serde(default)]
    pub remove: Vec<String>,
    /// Exact text replaced by other text, first match only.
    #[serde(default)]
    pub replace: Vec<Replace>,
}

/// One exact replacement in the system prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replace {
    pub find: String,
    pub with: String,
}

/// Edits to the tools the root agent is offered, by the engine's tool names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEdits {
    /// Tools the model is not offered.
    #[serde(default)]
    pub drop: Vec<String>,
    /// Tools offered under another name (`old = "new"`); the engine still runs them.
    #[serde(default)]
    pub rename: BTreeMap<String, String>,
    /// New descriptions (`name = "text"`).
    #[serde(default)]
    pub description: BTreeMap<String, String>,
    /// With reactive tool loading on: the tools offered directly (besides `tool_search` and
    /// `call_tool`), whatever the default core is; every other tool of the universe is
    /// deferred. Empty leaves the default core. Names are the engine's.
    #[serde(default)]
    pub core: Vec<String>,
}

/// The kind of subagent a recording is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvalRole {
    Task,
    Chunk,
    Reduce,
}

/// One recorded subagent report and the keys that select it. At least one key is required;
/// when several are given, all of them must match.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalReply {
    /// The subagent's task id: `t1`, `t2`, ... in the order the root spawns them.
    #[serde(default)]
    pub task_id: Option<String>,
    /// The brief, exactly (blank space is not compared).
    #[serde(default)]
    pub brief: Option<String>,
    /// Text the brief must contain (compared without regard to case).
    #[serde(default)]
    pub brief_contains: Option<String>,
    /// The kind of subagent: `task`, `chunk` or `reduce`.
    #[serde(default)]
    pub role: Option<EvalRole>,
    /// For a `chunk`: its number, from 1.
    #[serde(default)]
    pub chunk: Option<usize>,
    /// What the subagent reports back.
    pub report: String,
    /// Whether the subagent counts as having finished its task. Defaults to true.
    #[serde(default = "super::yes")]
    pub ok: bool,
    /// The reply answers one subagent only: once matched it is not offered again.
    #[serde(default)]
    pub once: bool,
}

/// What an evaluation session recorded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalResult {
    pub variant_config_hash: String,
    /// What the `code_mode` flag ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_mode: Option<EvalCodeMode>,
    /// Context figures of a run with the `task_scope` flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_scope: Option<EvalTaskScope>,
    /// `sha256:` over the first request's system prompt (working folder as `{workspace}`) and
    /// tools; `None` before the root agent made a request.
    pub prompt_hash: Option<String>,
    /// The first request's system prompt with the working folder as `{workspace}`.
    pub system_prompt_template: Option<String>,
    /// The root agent's first and latest requests, as sent.
    pub first_request: Option<EvalRequest>,
    pub last_request: Option<EvalRequest>,
    /// The assistant message the latest root request got back.
    pub last_reply: Option<serde_json::Value>,
    /// The reasoning effort the latest answered root request carried as sent, which is not
    /// always the one asked for; `None` when it named none (and from an older daemon).
    #[serde(default)]
    pub effort_sent: Option<String>,
    pub root: EvalLedger,
    pub subagents: EvalLedger,
    /// Calls whose endpoint reported no usage, counted from text length.
    pub estimated_calls: u64,
    pub warnings: Vec<String>,
    /// Errors the endpoint returned, in order.
    pub errors: Vec<String>,
    /// `cost_ceiling` or `token_ceiling` when a ceiling stopped the run.
    pub ceiling: Option<String>,
    /// The subagents the recordings answered, and the recordings' size and unused entries.
    pub answered: Vec<EvalAnswered>,
    pub replay: Option<EvalReplaySummary>,
    pub permissions: Vec<EvalPermission>,
    pub questions: Vec<EvalQuestion>,
    /// The session's working folder, as the prompt shows it.
    pub workspace_root: String,
    /// How the root agent's turn ended, as the daemon saw it; `None` while it runs.
    pub ended: Option<EvalEnd>,
    /// The root agent's last plan.
    pub plan: Option<serde_json::Value>,
    /// How the root agent was offered its tools and what it reached on demand; `None` before
    /// its first request.
    #[serde(default)]
    pub tool_loading: Option<EvalToolLoading>,
    /// Where the session's commands run; `None` from a daemon older than the field.
    #[serde(default)]
    pub sandbox: Option<EvalSandbox>,
    /// The run's Ratio harness and its turn; `None` for the native loop (and from a daemon
    /// older than 0.79).
    #[serde(default)]
    pub harness: Option<EvalHarness>,
    /// The harness the run chose for its subagents; `None` when it chose none (and from a daemon
    /// older than [`EVAL_COMPLETE_PROTOCOL`]).
    #[serde(default)]
    pub subagent_harness: Option<EvalSubagentHarness>,
}

/// Reactive tool loading in one run. Every name is the one the
/// model saw, after the variant's renames; `call` is the 1-based index of the root call whose
/// reply made the request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalToolLoading {
    /// `on` when the root's tool list was the fixed one with `tool_search` and `call_tool`,
    /// otherwise `off`.
    pub mode: String,
    /// The tools offered directly in the first request (without the two loader tools).
    pub core: Vec<String>,
    /// The tools reached through `tool_search` and `call_tool`, in catalog order.
    pub deferred: Vec<String>,
    /// Tools whose parameters a `tool_search` showed for the first time.
    pub searched: Vec<EvalSearched>,
    /// Calls to deferred tools, through `call_tool` or by name.
    pub called: Vec<EvalCalled>,
    /// The compact JSON size of the `tools` array of each root request, in order.
    pub tool_bytes_by_call: Vec<u64>,
    /// How many times the `tools` array differed from the request before it.
    pub tool_list_changes: u64,
    /// `sha256:` over the deferred tools' full schemas in catalog order; `None` with loading
    /// off.
    pub catalog_hash: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalSearched {
    pub names: Vec<String>,
    pub call: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalCalled {
    pub name: String,
    pub call: u64,
}

/// How an evaluation session's root turn ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalEnd {
    /// `completed`, `failed`, `paused` (a usage limit) or `timeout`.
    pub reason: String,
    /// The failure or the pause's reason.
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalRequest {
    pub system_prompt: String,
    /// Every message in the Chat Completions wire shape.
    pub messages: Vec<serde_json::Value>,
    /// Every tool in the Chat Completions wire shape.
    pub tools: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct EvalLedger {
    pub calls: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub cached_tokens: u64,
    pub cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalAnswered {
    pub task_id: String,
    pub brief: String,
    pub role: EvalRole,
    /// The index of the reply that answered, or `None` for an unknown key.
    pub reply: Option<usize>,
    pub ok: bool,
    pub report: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalReplaySummary {
    pub replies: usize,
    pub unused: Vec<usize>,
}

/// A permission request the daemon denied because nobody is there to answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalPermission {
    pub agent: String,
    pub tool: String,
    pub summary: String,
    pub decision: String,
}

/// A batch of `ask_user` questions the daemon answered with the recommended answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalQuestion {
    pub agent: String,
    pub questions: Vec<String>,
    pub answered_with: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalCodeMode {
    pub mode: String,
    #[serde(default)]
    pub programs: Vec<EvalProgram>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalProgram {
    pub call: String,
    #[serde(default)]
    pub inner: Vec<EvalInnerCall>,
    /// `done`, `error`, `budget`, `stopped` or `crashed`.
    pub outcome: String,
    #[serde(default)]
    pub exec_ms: u64,
    #[serde(default)]
    pub wall_ms: u64,
    #[serde(default)]
    pub output_chars: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalInnerCall {
    pub name: String,
    #[serde(default)]
    pub ok: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvalTaskScope {
    pub mode: String,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub compactions: u64,
    #[serde(default)]
    pub peak_context: u64,
    #[serde(default)]
    pub p95_context: u64,
    #[serde(default)]
    pub recalls: u64,
    #[serde(default)]
    pub refetches: u64,
    #[serde(default)]
    pub culled_calls: u64,
    /// By reason.
    #[serde(default)]
    pub fallbacks: std::collections::BTreeMap<String, u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PROTOCOL_VERSION, ProtocolVersion};

    #[test]
    fn legacy_eval_options_keep_the_workflow_pack_absent() {
        let options: EvalOptions = serde_json::from_value(serde_json::json!({
            "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"}
        }))
        .unwrap();
        assert_eq!(options.workflow_pack_dir, None);
        let encoded = serde_json::to_value(options).unwrap();
        assert!(encoded.get("workflow_pack_dir").is_none());
    }

    #[test]
    fn eval_options_round_trip_the_explicit_workflow_pack() {
        let path = "/fixtures/workflow-pack";
        let options: EvalOptions = serde_json::from_value(serde_json::json!({
            "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"},
            "workflow_pack_dir": path,
        }))
        .unwrap();
        assert_eq!(options.workflow_pack_dir.as_deref(), Some(path));
        let encoded = serde_json::to_value(options).unwrap();
        assert_eq!(encoded["workflow_pack_dir"], path);
    }

    #[test]
    fn an_explicit_eval_workflow_pack_requires_a_compatible_daemon_since_0_117() {
        assert!(reads_eval_workflow_pack_dir(PROTOCOL_VERSION));
        assert!(reads_eval_workflow_pack_dir(EVAL_WORKFLOW_PACK_PROTOCOL));
        assert!(!reads_eval_workflow_pack_dir(ProtocolVersion {
            major: EVAL_WORKFLOW_PACK_PROTOCOL.major,
            minor: EVAL_WORKFLOW_PACK_PROTOCOL.minor - 1,
        }));
        assert!(!reads_eval_workflow_pack_dir(ProtocolVersion {
            major: EVAL_WORKFLOW_PACK_PROTOCOL.major + 1,
            minor: EVAL_WORKFLOW_PACK_PROTOCOL.minor,
        }));
    }

    #[test]
    fn this_build_keeps_eval_commands_off_the_host_and_an_older_daemon_does_not() {
        assert!(keeps_eval_commands_off_the_host(PROTOCOL_VERSION));
        assert!(runs_eval_harnesses(EVAL_HARNESS_PROTOCOL));
        assert!(!runs_eval_harnesses(ProtocolVersion {
            major: EVAL_HARNESS_PROTOCOL.major,
            minor: EVAL_HARNESS_PROTOCOL.minor - 1,
        }));
        assert!(keeps_eval_commands_off_the_host(EVAL_SANDBOX_PROTOCOL));
        assert!(!keeps_eval_commands_off_the_host(ProtocolVersion {
            major: EVAL_SANDBOX_PROTOCOL.major,
            minor: EVAL_SANDBOX_PROTOCOL.minor - 1,
        }));
    }

    #[test]
    fn older_requests_name_no_subagent_harness_and_send_none() {
        let options: EvalOptions = serde_json::from_value(serde_json::json!({
            "model": {"base_url": "http://127.0.0.1:1/v1", "model_id": "m"},
            "ratio_tape": {"mode": "lenient", "tape": "t"},
        }))
        .unwrap();
        assert_eq!(options.subagent_harness, None);
        assert!(!options.force_subagent_harness);
        let mode = options.ratio_tape.as_ref().map(|tape| tape.mode);
        assert_eq!(mode, Some(EvalTapeMode::Lenient));
        assert!(!EvalTapeMode::Lenient.records() && EvalTapeMode::Full.records());
        let encoded = serde_json::to_value(options).unwrap();
        assert!(encoded.get("subagent_harness").is_none());
        assert!(encoded.get("force_subagent_harness").is_none());
    }

    #[test]
    fn the_complete_harness_options_need_their_own_protocol() {
        assert!(completes_eval_harnesses(EVAL_COMPLETE_PROTOCOL));
        assert!(!completes_eval_harnesses(ProtocolVersion {
            major: EVAL_COMPLETE_PROTOCOL.major,
            minor: EVAL_COMPLETE_PROTOCOL.minor - 1,
        }));
    }

    /// 0.118 is the `scope_ejected` session event and 0.119 the throwaway sandbox: a merge that
    /// gives both one number would make the older daemon look up to date.
    #[test]
    fn eval_sandboxes_need_a_daemon_since_0_119() {
        assert_eq!(
            EVAL_SANDBOX_RUN_PROTOCOL,
            ProtocolVersion {
                major: 0,
                minor: 119
            }
        );
        assert!(runs_eval_sandboxes(PROTOCOL_VERSION));
        assert!(runs_eval_sandboxes(EVAL_SANDBOX_RUN_PROTOCOL));
        assert!(!runs_eval_sandboxes(ProtocolVersion {
            major: EVAL_SANDBOX_RUN_PROTOCOL.major,
            minor: EVAL_SANDBOX_RUN_PROTOCOL.minor - 1,
        }));
    }
}
