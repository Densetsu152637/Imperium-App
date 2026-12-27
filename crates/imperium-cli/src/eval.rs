//! `imperium run`: one task through the real Imperium agent loop, against any OpenAI-compatible
//! endpoint, with the result printed as JSON. It is the harness evaluations of Imperium's own
//! models run through (see "Running evals through the harness" in docs/03-agent-engine.md).
//!
//! The session runs in the shared daemon (`session.eval_create`), so the user's permission rules,
//! path grants, isolation tier and protected folders apply exactly as they do in the app. This
//! module reads the command line, the task, the variant and the recordings, starts the session,
//! follows its events and prints what the daemon recorded.

pub mod replay;
pub mod variant;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use clap::ValueEnum;
use imperium_api::{Effort, PermissionMode};
use imperium_client::{Client, ClientError};
use imperium_config::Paths;
use imperium_protocol::PROTOCOL_VERSION;
use imperium_protocol::escalation::EscalationReport;
use imperium_protocol::jsonrpc::ErrorObject;
use imperium_protocol::methods::{
    ESCALATION_FLAG_PROTOCOL, Method, SessionCreateResult, SessionMode,
};
use imperium_protocol::methods::{
    EVAL_COMPLETE_PROTOCOL, EVAL_HARNESS_PROTOCOL, EVAL_PLUGIN_DIRS_PROTOCOL,
    EVAL_SANDBOX_PROTOCOL, EVAL_TAPE_PROTOCOL, EVAL_WORKFLOW_PACK_PROTOCOL, EvalModel,
    EvalModelAlias, EvalOptions, EvalRatioTape, EvalReply, EvalResult, EvalSandboxEnv,
    EvalSandboxMode, EvalSandboxOptions, EvalTapeMode, EvalVariant, SANDBOX_UNAVAILABLE,
    SessionDelete, SessionDeleteParams, SessionEvalCreate, SessionEvalCreateParams,
    SessionEvalResult, SessionEvalResultParams, SessionPromptPreview, SessionSend,
    SessionSendParams,
};
use imperium_protocol::methods::{LookupInstall, LookupInstallParams};
use imperium_protocol::session::{
    AgentEvent, Plan, ROOT_AGENT, SESSION_EVENT, SessionEvent, SessionEventParams,
};
use serde_json::{Value, json};

/// The version of the JSON this command prints.
/// Version 2 added the `sandbox` block and the `sandbox_unavailable` exit reason (exit code 4).
/// Version 3 added `harness` (the Ratio harness that ran, or `{ "name": "native" }`) and `ratio`
/// (what it recorded).
pub const SCHEMA_VERSION: u32 = 3;

/// What `{workspace}` stands for in a prompt that is printed without a real folder.
const WORKSPACE_PLACEHOLDER: &str = "{workspace}";

/// The loop flags `--flag key=value` (and a variant file's `[flags]`) understand.
pub const FLAGS: &[(&str, &str)] = &[
    (
        "max_steps",
        "most model calls the root agent makes in the turn (default 50)",
    ),
    (
        "effort",
        "reasoning effort: low, medium, high or max (--effort wins)",
    ),
    (
        "auto_compact",
        "true or false: compact the conversation when it nears the context window (default false)",
    ),
    (
        "auto_compact_at",
        "share of the window (0 to 1) at which a running turn compacts; 0 is off (default off)",
    ),
    (
        "knowledge",
        "true or false: knowledge agents and their tools (default true)",
    ),
    (
        "attended",
        "true or false: act as if a person reads the turns, which turns the harness aids that \
         talk to one on when `harness` allows it (default false)",
    ),
    (
        "harness",
        "on, off or auto: the harness aids for small models while attended (default auto)",
    ),
    (
        "tool_loading",
        "on, off or auto: a small fixed tool list with tool_search and call_tool (default off)",
    ),
    (
        "task_scope",
        "on, off or auto: let finished tasks' tool results leave the conversation, and report \
         the context figures as `task_scope` (default off)",
    ),
    (
        "result_spill",
        "true or false: save a tool result too large for the conversation to a file and show a preview and the path (default false, unlike the setting, so baselines stay comparable)",
    ),
    (
        "clear_stale_results",
        "true or false: stub old file reads, searches and fetches before a compaction summary (default true)",
    ),
    (
        "parallel_reads",
        "0 to 8: most read-only calls of one step run at once, results in call order (default 0)",
    ),
    (
        "lookup",
        "true or false: offer the built-in reference server when `mcp.builtin.lookup.enabled` is on (default false)",
    ),
    (
        "ratio.steps",
        "interpreter steps of one Ratio harness turn, no more than ratio.limits.steps",
    ),
    (
        "ratio.heap_mb",
        "heap of one Ratio harness turn in MiB, no more than ratio.limits.heap_mb",
    ),
    (
        "ratio.call_depth",
        "nested calls of a Ratio harness, no more than ratio.limits.call_depth",
    ),
    (
        "ratio.trust",
        "allow, ask or deny: a package's trust sites in this run; allow relaxes ask for your own packages only (default ratio.trust)",
    ),
];

/// `--sandbox`: whether the run needs the throwaway sandbox its commands run in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SandboxMode {
    // Plain comments, not doc comments: the flag's own help describes the values.
    // Commands run in a throwaway sandbox when there is one, and are refused otherwise.
    Auto,
    // Without a throwaway sandbox the run is refused before any model call (exit code 4).
    Require,
    // No sandbox is made, every command is refused and the workspace is read-only (a plan-only
    // run).
    None,
}

impl From<SandboxMode> for EvalSandboxMode {
    fn from(mode: SandboxMode) -> Self {
        match mode {
            SandboxMode::Auto => EvalSandboxMode::Auto,
            SandboxMode::Require => EvalSandboxMode::Require,
            SandboxMode::None => EvalSandboxMode::None,
        }
    }
}

/// `--ratio-tape-mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum TapeModeArg {
    // Plain comments, as for `SandboxMode`: the flag's own help describes the values.
    Record,
    Replay,
    // A replay that makes an effect live where its request differs from the tape's.
    Lenient,
    // A recording that also holds a digest of every output-only effect.
    Full,
}

impl From<TapeModeArg> for EvalTapeMode {
    fn from(mode: TapeModeArg) -> Self {
        match mode {
            TapeModeArg::Record => EvalTapeMode::Record,
            TapeModeArg::Replay => EvalTapeMode::Replay,
            TapeModeArg::Lenient => EvalTapeMode::Lenient,
            TapeModeArg::Full => EvalTapeMode::Full,
        }
    }
}

/// The first line of a tape file: what it holds and the digest of the tape after it, so a file
/// edited by even one byte is refused before the daemon reads it.
const TAPE_FORMAT: &str = "imperium-ratio-tape";

fn sha256_hex(text: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads a tape file: its header, then the tape, whose digest must match the header's.
fn read_tape(path: &Path) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("could not read the tape {}", path.display()))?;
    let (header, tape) = text
        .split_once('\n')
        .with_context(|| format!("{} is not a tape file", path.display()))?;
    let header: Value = serde_json::from_str(header)
        .with_context(|| format!("{} is not a tape file", path.display()))?;
    if header["format"] != TAPE_FORMAT {
        bail!("{} is not an Imperium Ratio tape", path.display());
    }
    if header["sha256"].as_str() != Some(sha256_hex(tape).as_str()) {
        bail!(
            "the tape {} was refused: its contents changed since it was recorded",
            path.display()
        );
    }
    Ok(tape.to_string())
}

/// Writes a recorded tape with its header.
fn write_tape(
    path: &Path,
    tape: &str,
    harness: &imperium_protocol::methods::EvalHarness,
) -> anyhow::Result<()> {
    let header = json!({
        "format": TAPE_FORMAT,
        "sha256": sha256_hex(tape),
        "harness": harness.name,
        "hash": harness.hash,
        "ratio": harness.ratio_version,
        "ir": harness.ir_version,
        "tape": harness.tape_version,
    });
    std::fs::write(path, format!("{header}\n{tape}"))
        .with_context(|| format!("could not write the tape {}", path.display()))
}

/// An on/off switch on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Switch {
    On,
    Off,
}

/// `imperium run`: run one task through the agent loop and print the result as JSON.
#[derive(Debug, Clone, clap::Args)]
pub struct RunArgs {
    /// Run a task and print its result. Required to run a task (`--print-prompt` needs it not).
    #[arg(long, required_unless_present = "print_prompt")]
    pub headless: bool,
    /// Print the result as JSON. It is the only output format; scripts pass it to say so.
    #[arg(long)]
    pub json: bool,
    /// Print the resolved system prompt and tool schemas as JSON and stop, without calling a
    /// model. The prompt shows `{workspace}` where the working folder goes.
    #[arg(long, conflicts_with_all = ["task", "subagent_replay"])]
    pub print_prompt: bool,
    /// The task: a JSON file with a `prompt` (its other fields are kept in the output), or the
    /// prompt itself.
    #[arg(long, required_unless_present_any = ["print_prompt", "suite"])]
    pub task: Option<String>,
    /// The folder the agent works in, as a project of the daemon: the user's permission rules,
    /// grants and isolation tier for it apply. Point it at a copy: the tools can change it where
    /// the permission mode lets them.
    #[arg(long, required_unless_present_any = ["print_prompt", "suite"])]
    pub workspace: Option<PathBuf>,
    /// The root model's endpoint: an OpenAI-compatible base URL such as
    /// `http://127.0.0.1:8080/v1`, optionally followed by `#<model id>`.
    #[arg(long, required_unless_present_any = ["print_prompt", "suite"])]
    pub root_model: Option<String>,
    /// The root model's id at that endpoint (when `--root-model` has no `#<id>`).
    #[arg(long)]
    pub model_id: Option<String>,
    /// The environment variable that holds the endpoint's API key. The key is never printed.
    #[arg(long, value_name = "VAR")]
    pub api_key_env: Option<String>,
    /// The root model runs on this machine (a local llama-server): the harness aids that are
    /// `auto` count as on, as in the product, where `auto` means on for a local model.
    #[arg(long)]
    pub local: bool,
    /// Look up named variants under this folder's `config` folder (laid out as
    /// `IMPERIUM_HOME`) instead of the user's own.
    #[arg(long, value_name = "DIR")]
    pub config_home: Option<PathBuf>,
    /// Run the named agent file (`agents/<name>.md`) as the root agent instead of the standard
    /// root: its instructions follow the base ones and only the tools it lists are offered; a
    /// file that lists `tools` with nothing in the list has none (a single-turn critic).
    #[arg(long, value_name = "NAME")]
    pub agent: Option<String>,
    /// The root model's context window in tokens.
    #[arg(long, value_name = "N")]
    pub context_tokens: Option<u64>,
    /// How hard a model that can reason thinks: low, medium, high or max.
    #[arg(long)]
    pub effort: Option<Effort>,
    /// Turn thinking on or off by sending `chat_template_kwargs.enable_thinking` (llama.cpp,
    /// vLLM).
    #[arg(long, value_enum)]
    pub thinking: Option<Switch>,
    /// A JSON object sent as `chat_template_kwargs` with every request of the root model.
    #[arg(long, value_name = "JSON")]
    pub chat_template_kwargs: Option<String>,
    /// A named variant (`<config>/harness-variants/<name>.toml`) or the path of a variant file.
    #[arg(long)]
    pub variant: Option<String>,
    /// A text file appended to the root agent's system prompt, after any variant's edits.
    #[arg(long, value_name = "FILE")]
    pub prompt_overlay: Option<PathBuf>,
    /// A loop flag, `key=value`; repeatable. The flags are listed in docs/03-agent-engine.md:
    /// max_steps, effort, auto_compact, auto_compact_at, knowledge, attended, harness, tool_loading,
    /// clear_stale_results, result_spill, parallel_reads, task_scope. For a Ratio harness, `ratio.steps`,
    /// `ratio.heap_mb` and `ratio.call_depth` lower a limit of your `ratio.limits` (never raise
    /// it), and `ratio.trust` sets what its trust sites do.
    #[arg(long = "flag", value_name = "KEY=VALUE")]
    pub flags: Vec<String>,
    /// Answer subagents from this recordings file instead of running them (no model calls for
    /// subagents). A task file with a `subagent_replay` object is used when this is not given.
    #[arg(long, value_name = "FILE")]
    pub subagent_replay: Option<PathBuf>,
    /// Run this Ratio harness as the root agent's loop instead of the native one: a harness
    /// profile (`consul`, or one of your agents/ files with `harness: ratio:...`), a package
    /// (`user:consul`, `std:default`) or a `.ratio` file. Needs `ratio.enabled` (on by default) in your
    /// own configuration. A file under `<config>/harnesses/` has your trust, any other file a
    /// project's. With `--print-prompt`, prints the prompt as the harness's entry sees it, its
    /// pinned hashes and texts, without calling a model. `--harness` is the old name.
    #[arg(
        long = "profile",
        alias = "harness",
        value_name = "PROFILE|PACKAGE|FILE"
    )]
    pub harness: Option<String>,
    /// The run's mode, stated explicitly so a scored baseline cannot change with a default:
    /// `chat` is the native loop (no `--harness`), `code` runs the Ratio harness `--harness`
    /// names, else your code harness (`harness.select`, else `std:default`). Without it the
    /// run is a Home run, in chat, unless `--harness` is given. The result's `harness` says
    /// which ran: `native` is chat.
    #[arg(long, value_name = "MODE")]
    pub mode: Option<imperium_protocol::methods::SessionMode>,
    /// A model name the harness uses, resolved to this run's own endpoint: `<name>=root` (the
    /// root model) or `<name>=<base url>#<model id>` (another model at the same endpoint);
    /// repeatable. Never a model of your catalogue or another endpoint.
    #[arg(long = "model-alias", value_name = "NAME=TARGET")]
    pub model_aliases: Vec<String>,
    /// Record the harness's turn to this tape file, or replay it from the file
    /// (`--ratio-tape-mode`). A replay calls no model and answers every effect from the tape; a
    /// tape whose contents changed since it was written is refused.
    #[arg(long, value_name = "FILE", requires = "harness")]
    pub ratio_tape: Option<PathBuf>,
    /// The harness every subagent of the run starts with, given as for `--harness` (`native` for
    /// the native loop). A harness that `spawn_agent` or an agent file names still wins.
    #[arg(
        long = "subagent-profile",
        alias = "subagent-harness",
        value_name = "PROFILE|PACKAGE|FILE"
    )]
    pub subagent_harness: Option<String>,
    /// Use `--subagent-harness` for every subagent, whatever harness is named for it.
    #[arg(
        long = "force-subagent-profile",
        alias = "force-subagent-harness",
        requires = "subagent_harness"
    )]
    pub force_subagent_harness: bool,
    /// What `--ratio-tape` does: `record` the turn, or `replay` it. `full` records a digest of
    /// every output too, which a replay checks. `lenient` replays, but makes an effect live when
    /// its request differs from the tape's, and lists its key in the result's
    /// `ratio.tape.diverged`. With `--subagent-replay`, a replay takes the subagents' reports
    /// from those recordings before the tape.
    #[arg(long, value_enum, default_value_t = TapeModeArg::Record, requires = "ratio_tape")]
    pub ratio_tape_mode: TapeModeArg,
    /// Stop before the next model call once this much has been spent, in US dollars. Needs
    /// prices (`--price-in` and `--price-out`).
    #[arg(long, value_name = "USD")]
    pub cost_ceiling: Option<f64>,
    /// Stop before the next model call once this many tokens (prompt plus completion, over all
    /// agents) have been used.
    #[arg(long, value_name = "N")]
    pub token_ceiling: Option<u64>,
    /// Price of a million prompt tokens in US dollars, for the cost ledger.
    #[arg(long, value_name = "USD")]
    pub price_in: Option<f64>,
    /// Price of a million completion tokens in US dollars, for the cost ledger.
    #[arg(long, value_name = "USD")]
    pub price_out: Option<f64>,
    /// How the agent's tool calls are checked, on top of the user's permission rules and the
    /// isolation tier. A call that would ask is always denied: nobody answers. `default` is the
    /// most a run gets: `accept_edits` and `full` are lowered to it with a warning.
    #[arg(long, default_value_t = PermissionMode::Default)]
    pub permission_mode: PermissionMode,
    /// Allow a tool call in this run, in the grammar of `permissions.allow`, for example
    /// `Bash(cargo test)` (repeatable). It decides only inside the throwaway sandbox; deny and
    /// ask rules still come first.
    #[arg(long = "allow", value_name = "RULE")]
    pub allow: Vec<String>,
    /// Where the agent's commands run. A headless run never runs a command on this machine, in
    /// any permission mode: `auto` runs them in a throwaway sandbox when there is one and
    /// refuses them otherwise; `require` refuses the run before any model call when there is
    /// none (exit code 4, `sandbox_unavailable`); `none` makes no copy, refuses every command
    /// and leaves the folder read-only. The run works in a copy of `--workspace` (secret files
    /// left out) that is deleted when the run ends; bubblewrap on Linux is the only backend for
    /// commands so far.
    #[arg(long, value_enum, default_value_t = SandboxMode::Auto)]
    pub sandbox: SandboxMode,
    /// After the run, write the sandbox copy's changes back onto `--workspace` (never `.git/`,
    /// links or the safety floor's paths; a file changed meanwhile is left alone).
    #[arg(long)]
    pub sandbox_apply: bool,
    /// Share the host's network whole with the sandbox's commands (off by default).
    #[arg(long, value_enum, default_value = "off")]
    pub sandbox_network: Switch,
    /// A read-only grant in the sandbox for a tool chain (repeatable); floored paths are refused.
    #[arg(long = "sandbox-read", value_name = "PATH")]
    pub sandbox_read: Vec<PathBuf>,
    /// Pass one environment variable, with this shell's value, into the sandbox (repeatable);
    /// secret-shaped names are refused.
    #[arg(long = "sandbox-env", value_name = "NAME")]
    pub sandbox_env: Vec<String>,
    /// Leave matching paths out of the sandbox copy (repeatable).
    #[arg(long = "sandbox-exclude", value_name = "GLOB")]
    pub sandbox_exclude: Vec<String>,
    /// Copy one file the secret patterns would leave out (repeatable; no globs).
    #[arg(long = "sandbox-include-secret", value_name = "PATH")]
    pub sandbox_include_secret: Vec<String>,
    /// Refuse a larger workspace before any model call, in MiB (default 2048).
    #[arg(long, value_name = "MIB")]
    pub sandbox_max_copy_mb: Option<u64>,
    /// How far the sandbox's run folder may grow past the copy, in MiB (default 4096).
    #[arg(long, value_name = "MIB")]
    pub sandbox_disk_mb: Option<u64>,
    /// Stop the run after this many seconds.
    #[arg(long, default_value_t = 1800, value_name = "SECONDS")]
    pub timeout_s: u64,
    /// Write the session's events, one JSON object per line, to this file.
    #[arg(long, value_name = "FILE")]
    pub journal: Option<PathBuf>,
    /// Give the run the skills of this plugin folder (a plugin, or a folder of plugins); only
    /// its skills, none of its hooks, commands, agents or servers. Repeatable. The task can
    /// invoke one by name, `/<plugin>:<skill> [arguments]`, as a user would.
    #[arg(long = "plugin-dir", value_name = "DIR")]
    pub plugin_dirs: Vec<PathBuf>,
    /// Use one trusted local workflow pack for this evaluation.
    #[arg(long, value_name = "PATH")]
    pub workflow_pack_dir: Option<PathBuf>,
    /// Let the run ask for escalation (`std:consul_escalation`); never set by configuration.
    #[arg(long, value_name = "PACKAGE", value_parser = ["std:default", "std:consul_escalation"])]
    pub escalation: Option<String>,
    /// Fetch the lookup packs the run needs; a headless run fetches nothing otherwise.
    #[arg(long)]
    pub fetch_lookup_packs: bool,
    /// Run a test suite with `--harness` and print its report.
    #[arg(long, value_name = "FILE", requires = "harness")]
    pub suite: Option<PathBuf>,
    /// An earlier report to compare with.
    #[arg(long, value_name = "FILE", requires = "suite")]
    pub baseline: Option<PathBuf>,
    /// Keep the run tapes of the suite here.
    #[arg(long, value_name = "DIR", requires = "suite")]
    pub keep_tapes: Option<PathBuf>,
    /// Leave wall-clock times out of the report.
    #[arg(long, requires = "suite")]
    pub no_wall: bool,
}

/// What a run came to: the JSON to print and the process exit code.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub json: Value,
    /// 0 when the root agent finished its turn; 3 when the run stopped early (see the JSON's
    /// `exit_reason`); 4 when `--sandbox require` found no throwaway sandbox.
    pub code: i32,
}

/// Runs the command in the daemon `client` is connected to: one task, or the prompt printout.
pub async fn run(client: &mut Client, args: RunArgs) -> anyhow::Result<Outcome> {
    let printing = args.print_prompt;
    if args.suite.is_some() && args.escalation.is_some() {
        anyhow::bail!("--escalation does not apply to --suite");
    }
    if args.suite.is_some() {
        return run_suite(client, args).await;
    }
    if matches!(
        args.permission_mode,
        PermissionMode::Full | PermissionMode::AcceptEdits
    ) {
        eprintln!(
            "warning: --permission-mode {} is lowered to default: a headless run never allows \
             more, and a call that would ask is denied",
            args.permission_mode
        );
    }
    let setup = Setup::new(&args)?;
    let protocol = client.daemon().protocol;
    // `std:default` is unbound; either value needs a daemon that reads the flag.
    if args.escalation.is_some() && !reads_escalation_flag(protocol) {
        bail!(
            "the daemon speaks protocol {protocol}, but --escalation needs \
             {ESCALATION_FLAG_PROTOCOL} or later: restart or upgrade the daemon"
        );
    }
    let escalation = args.escalation.as_deref() == Some(CONSUL_ESCALATION);
    if setup.options.workflow_pack_dir.is_some()
        && !imperium_protocol::methods::reads_eval_workflow_pack_dir(protocol)
    {
        bail!(
            "the daemon speaks protocol {protocol}, but --workflow-pack-dir needs \
             {EVAL_WORKFLOW_PACK_PROTOCOL} or later: restart or upgrade the daemon"
        );
    }
    let project_dir = match &args.workspace {
        Some(dir) => {
            let dir = std::path::absolute(dir)
                .with_context(|| format!("the workspace {}", dir.display()))?;
            if !dir.is_dir() {
                bail!("the workspace {} is not a folder", dir.display());
            }
            Some(dir.to_string_lossy().into_owned())
        }
        None => None,
    };
    // The only time a headless run downloads: the user asked for it with the flag.
    if args.fetch_lookup_packs && !printing {
        client
            .call::<LookupInstall>(LookupInstallParams::default())
            .await
            .context("could not fetch the lookup packs")?;
    }
    let params = SessionEvalCreateParams {
        environment_id: None,
        project_dir,
        options: setup.options.clone(),
        suite: None,
        baseline: None,
        keep_tapes: None,
        no_wall: false,
    };
    if printing {
        let wants_harness = setup.options.harness.is_some();
        // An older daemon drops `harness` from a preview unread and prints the native prompt.
        if wants_harness && !imperium_protocol::methods::selects_harnesses(protocol) {
            bail!(
                "the daemon speaks protocol {}.{}, older than {}.{}, and would print the native \
                 prompt for --print-prompt --harness: restart or upgrade the daemon",
                protocol.major,
                protocol.minor,
                imperium_protocol::methods::HARNESS_SELECTION_PROTOCOL.major,
                imperium_protocol::methods::HARNESS_SELECTION_PROTOCOL.minor
            );
        }
        let preview = client.call::<SessionPromptPreview>(params).await?;
        if wants_harness && preview.harness.is_none() {
            bail!("the daemon did not apply the harness to the prompt it printed");
        }
        return Ok(Outcome {
            json: json!({
                "schema_version": SCHEMA_VERSION,
                "mode": "print_prompt",
                "engine": engine_json(),
                "variant": variant_json(&setup.options.variant, &preview.variant_config_hash, &preview.warnings),
                "context_tokens": args.context_tokens,
                "prompt_hash": preview.prompt_hash,
                "system_prompt": preview.system_prompt,
                "workspace_placeholder": WORKSPACE_PLACEHOLDER,
                "tools": preview.tools,
                "deferred_tools": preview.deferred_tools,
                "tool_loading": preview.tool_loading,
                "harness": preview.harness,
            }),
            code: 0,
        });
    }

    let started = std::time::Instant::now();
    // A daemon older than the sandbox drops `sandbox` unread and would run the commands on the
    // host: refused before anything is asked of it.
    if !imperium_protocol::methods::keeps_eval_commands_off_the_host(protocol) {
        let reason = format!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and would run the agent's \
             commands on this machine",
            protocol.major,
            protocol.minor,
            EVAL_SANDBOX_PROTOCOL.major,
            EVAL_SANDBOX_PROTOCOL.minor
        );
        let sandbox = json!({
            "mode": setup.options.sandbox,
            "available": false,
            "backend": null,
            "reason": reason,
        });
        let message = format!("{reason}: restart or upgrade the daemon");
        return Ok(refused(&args, &setup, message, sandbox, started));
    }
    // A daemon older than the throwaway sandbox drops `sandbox_options` unread: it would neither
    // apply the changes nor honour a grant.
    if !setup.options.sandbox_options.is_default()
        && !imperium_protocol::methods::runs_eval_sandboxes(protocol)
    {
        bail!(old_daemon_message(protocol));
    }
    // A daemon older than Ratio harnesses drops `harness` and `model_aliases` unread and runs the
    // native loop, which the run would report and score as the harness: refused here.
    if setup.options.ratio_tape.is_some()
        && !imperium_protocol::methods::records_eval_tapes(protocol)
    {
        bail!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and would ignore --ratio-tape: \
             restart or upgrade the daemon",
            protocol.major,
            protocol.minor,
            EVAL_TAPE_PROTOCOL.major,
            EVAL_TAPE_PROTOCOL.minor
        );
    }
    // One older than the complete harness options drops the subagents' harness unread, and knows
    // neither the later tape modes nor the `ratio.*` flags.
    if needs_complete_harnesses(&setup.options)
        && !imperium_protocol::methods::completes_eval_harnesses(protocol)
    {
        bail!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and does not know \
             --subagent-harness, --ratio-tape-mode lenient or full, or --flag ratio.*: restart or \
             upgrade the daemon",
            protocol.major,
            protocol.minor,
            EVAL_COMPLETE_PROTOCOL.major,
            EVAL_COMPLETE_PROTOCOL.minor
        );
    }
    // A daemon older than `plugin_dirs` drops them unread, and the task's `/<skill>` would reach
    // the model as plain text.
    if !setup.options.plugin_dirs.is_empty()
        && !imperium_protocol::methods::reads_eval_plugin_dirs(protocol)
    {
        bail!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and would ignore --plugin-dir: \
             restart or upgrade the daemon",
            protocol.major,
            protocol.minor,
            EVAL_PLUGIN_DIRS_PROTOCOL.major,
            EVAL_PLUGIN_DIRS_PROTOCOL.minor
        );
    }
    // A daemon older than session modes drops `mode` unread, and the run would take the wrong loop.
    if setup.options.mode.is_some() && !imperium_protocol::methods::has_session_modes(protocol) {
        bail!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and would ignore --mode: \
             restart or upgrade the daemon",
            protocol.major,
            protocol.minor,
            imperium_protocol::methods::SESSION_MODE_PROTOCOL.major,
            imperium_protocol::methods::SESSION_MODE_PROTOCOL.minor
        );
    }
    let wants_harness = setup.options.harness.is_some() || !setup.options.model_aliases.is_empty();
    if wants_harness && !imperium_protocol::methods::runs_eval_harnesses(protocol) {
        bail!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and would ignore --harness and \
             --model-alias and run the native loop: restart or upgrade the daemon",
            protocol.major,
            protocol.minor,
            EVAL_HARNESS_PROTOCOL.major,
            EVAL_HARNESS_PROTOCOL.minor
        );
    }
    let created = match create(client, params, escalation).await {
        Ok(created) => created,
        Err(imperium_client::ClientError::Rpc(error)) if sandbox_unavailable(&error) => {
            let sandbox = error
                .data
                .as_ref()
                .map_or(Value::Null, |data| data["sandbox"].clone());
            return Ok(refused(&args, &setup, error.message, sandbox, started));
        }
        Err(error) => return Err(error.into()),
    };
    let session_id = created.session_id.clone();
    let sent = client
        .call::<SessionSend>(SessionSendParams {
            session_id: session_id.clone(),
            text: setup.task.prompt.clone(),
            mode: None,
            agent_id: None,
            confirm_budget: None,
            attachments: Vec::new(),
            // The run's task is the user's own prompt, so `/<skill>` in it is invoked.
            typed: true,
        })
        .await;
    if let Err(error) = sent {
        let _ = delete(client, &session_id).await;
        return Err(error.into());
    }
    let mut log = EventLog::default();
    let end = follow(client, &session_id, args.timeout_s, &mut log).await;
    let wall_time_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let result = client
        .call::<SessionEvalResult>(SessionEvalResultParams {
            session_id: session_id.clone(),
        })
        .await;
    let _ = delete(client, &session_id).await;
    let result = result?;
    if let Some(path) = &args.journal {
        write_journal(path, &log.events)?;
    }
    for warning in &result.warnings {
        eprintln!("warning: variant {}: {warning}", setup.options.variant.id);
    }
    let mut exit_reason = exit_reason(&end, &result);
    let mut error = end.error();
    // A result that does not say where commands ran came from a daemon that may have run them
    // on the host: the run failed, whatever the agent did.
    if result.sandbox.is_none() {
        exit_reason = "error";
        error = json!(
            "the daemon did not say where the run's commands ran (no `sandbox` in its result), \
             so they may have run on this machine: restart or upgrade the daemon"
        );
    }
    // A run that asked for a harness and got a result without one did not run it.
    if setup.options.harness.is_some() && result.harness.is_none() {
        exit_reason = "error";
        error = json!(
            "the daemon did not report the harness it ran (no `harness` in its result), so the \
             run may have used the native loop: restart or upgrade the daemon"
        );
    }
    // A recorded tape goes to its file, with its header.
    if let Some(path) = &args.ratio_tape
        && EvalTapeMode::from(args.ratio_tape_mode).records()
    {
        match result
            .harness
            .as_ref()
            .and_then(|h| h.tape.as_ref().map(|t| (h, t)))
        {
            Some((harness, tape)) => write_tape(path, tape, harness)?,
            None => {
                exit_reason = "error";
                error = json!("the harness's turn recorded no tape");
            }
        }
    }
    let priced = setup.options.model.price_in.is_some() || setup.options.model.price_out.is_some();
    // A harness's own reply and error stand for the turn's (its model calls are its methods').
    let (harness, ratio, final_reply) = match &result.harness {
        Some(h) => {
            if let Some(message) = &h.error {
                error = json!(format!("the harness {} raised {message}", h.name));
            }
            (
                json!({
                    "name": h.name,
                    "version": h.version,
                    "hash": h.hash,
                    "closure_hash": h.closure_hash,
                    "source": h.source,
                    "status": h.status,
                }),
                json!({
                    "metrics": h.metrics,
                    "scores": h.scores,
                    "labels": h.labels,
                    "expectations": h.expectations,
                    "trust_sites": h.trust_sites,
                    "authored": h.authored,
                    "tape": h.tape_report,
                }),
                h.reply.as_ref().map_or(Value::Null, |reply| json!(reply)),
            )
        }
        None => (
            json!({ "name": "native" }),
            Value::Null,
            final_reply(&result),
        ),
    };
    let json = json!({
        "schema_version": SCHEMA_VERSION,
        "mode": "run",
        "engine": engine_json(),
        "task": setup.task.json(),
        "agent": args.agent,
        "model": setup.model_json(),
        "effort_sent": result.effort_sent,
        "variant": variant_json(&setup.options.variant, &result.variant_config_hash, &result.warnings),
        "prompt_hash": result.prompt_hash,
        "system_prompt": result.last_request.as_ref().map(|request| request.system_prompt.clone()),
        "tools": result.first_request.as_ref().map_or_else(Vec::new, |request| request.tools.clone()),
        "tool_loading": result.tool_loading,
        "transcript": transcript(&result),
        "final_reply": final_reply,
        "harness": harness,
        "subagent_harness": subagent_harness_json(&result),
        "ratio": ratio,
        "plan": result
            .plan
            .clone()
            .or_else(|| log.plan.as_ref().and_then(|plan| serde_json::to_value(plan).ok())),
        "subagents": subagents_json(&log, &result),
        "replay": result.replay,
        "ledger": {
            "total": total_ledger(&result, priced),
            "root": ledger_json(&result.root, priced),
            "subagents": ledger_json(&result.subagents, priced),
            "calls_without_reported_usage": result.estimated_calls,
            "priced": priced,
            "cost_ceiling_usd": args.cost_ceiling,
            "token_ceiling": args.token_ceiling,
        },
        "wall_time_ms": wall_time_ms,
        "exit_reason": exit_reason,
        "error": error,
        "root_tool_calls": log.tool_calls,
        "failed_tool_calls": log.failed_tool_calls,
        "permission_requests": result.permissions,
        "questions_asked": result.questions,
        "compactions": log.compactions,
        "task_scope": result.task_scope,
        "notices": log.notices,
        "endpoint_errors": result.errors,
        "sandbox": result.sandbox,
        "escalation": escalation_json(escalation, result.harness.is_some(), &log.events),
    });
    let mut json = json;
    // Only a run with the `code_mode` flag has the block.
    if let Some(code_mode) = &result.code_mode {
        json["code_mode"] = json!(code_mode);
    }
    let code = if exit_reason == "completed" { 0 } else { 3 };
    Ok(Outcome { json, code })
}

/// The `--escalation` value that binds the takeover; `std:default` binds nothing.
const CONSUL_ESCALATION: &str = "std:consul_escalation";

/// Whether the daemon reads `--escalation`; an older one would silently ignore it.
fn reads_escalation_flag(protocol: imperium_protocol::ProtocolVersion) -> bool {
    (protocol.major, protocol.minor)
        >= (
            ESCALATION_FLAG_PROTOCOL.major,
            ESCALATION_FLAG_PROTOCOL.minor,
        )
}

/// `session.eval_create`, with `escalation` beside the typed params (`EvalOptions` has no field
/// for it).
async fn create(
    client: &mut Client,
    params: SessionEvalCreateParams,
    escalation: bool,
) -> Result<SessionCreateResult, ClientError> {
    if !escalation {
        return client.call::<SessionEvalCreate>(params).await;
    }
    let mut params =
        serde_json::to_value(params).map_err(|error| ClientError::Protocol(error.to_string()))?;
    params["escalation"] = Value::Bool(true);
    let value = client
        .call_value(<SessionEvalCreate as Method>::NAME, params)
        .await?;
    serde_json::from_value(value).map_err(|error| ClientError::Protocol(error.to_string()))
}

/// The run's `escalation` object, there whether or not anything was bound. A run with a harness
/// is in work mode; chat never escalates, so it reports `enabled: false`.
fn escalation_json(asked: bool, work: bool, events: &[AgentEvent]) -> Value {
    let mode = if work {
        SessionMode::Code
    } else {
        SessionMode::Chat
    };
    json!(EscalationReport::from_events(
        asked && work,
        Some(mode),
        events
    ))
}

/// Whether the run asks for something only a daemon with the complete harness evaluation options
/// understands.
fn needs_complete_harnesses(options: &EvalOptions) -> bool {
    let later_mode = options
        .ratio_tape
        .as_ref()
        .is_some_and(|tape| matches!(tape.mode, EvalTapeMode::Lenient | EvalTapeMode::Full));
    later_mode
        || options.subagent_harness.is_some()
        || options
            .variant
            .flags
            .keys()
            .any(|key| key.starts_with("ratio."))
}

/// The harness the run chose for its subagents, `null` when it chose none.
fn subagent_harness_json(result: &EvalResult) -> Value {
    let Some(chosen) = &result.subagent_harness else {
        return Value::Null;
    };
    let mut shown = json!(chosen.harness);
    shown["forced"] = json!(chosen.forced);
    shown
}

/// Why `--sandbox-*` options are refused on a daemon speaking `protocol`.
fn old_daemon_message(protocol: imperium_protocol::ProtocolVersion) -> String {
    format!(
        concat!(
            "the daemon speaks protocol {}.{}, older than {}.{}, and does not read the ",
            "--sandbox-* options: restart or upgrade the daemon"
        ),
        protocol.major,
        protocol.minor,
        imperium_protocol::methods::EVAL_SANDBOX_RUN_PROTOCOL.major,
        imperium_protocol::methods::EVAL_SANDBOX_RUN_PROTOCOL.minor
    )
}

/// `--sandbox-*`: grants made absolute here (the daemon checks them against the floor), and each
/// `--sandbox-env` variable with this shell's value (one this shell does not have is not passed).
fn sandbox_options(args: &RunArgs) -> anyhow::Result<EvalSandboxOptions> {
    let read = args
        .sandbox_read
        .iter()
        .map(|path| {
            std::fs::canonicalize(path)
                .with_context(|| format!("--sandbox-read {}", path.display()))
                .map(|path| path.display().to_string())
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    // The key of the run's own endpoint is the daemon's call to make and never the commands'.
    if let Some(key) = &args.api_key_env
        && let Some(name) = args
            .sandbox_env
            .iter()
            .find(|name| name.eq_ignore_ascii_case(key))
    {
        // Name the variable as the user wrote it: it is the argument to fix.
        bail!(
            "--sandbox-env {name} is the variable --api-key-env reads the endpoint's key from: {}",
            "a command in the sandbox does not get it"
        );
    }
    let env = args
        .sandbox_env
        .iter()
        .filter_map(|name| {
            std::env::var(name).ok().map(|value| EvalSandboxEnv {
                name: name.clone(),
                value,
            })
        })
        .collect();
    Ok(EvalSandboxOptions {
        apply: args.sandbox_apply,
        network: args.sandbox_network == Switch::On,
        read,
        env,
        exclude: args.sandbox_exclude.clone(),
        include_secret: args.sandbox_include_secret.clone(),
        max_copy_mb: args.sandbox_max_copy_mb,
        disk_mb: args.sandbox_disk_mb,
    })
}

/// The first protocol whose daemon carries out a suite's fields.
const SUITE_PROTOCOL: (u32, u32) = (0, 131);

/// `--suite`: has the daemon run the suite and answers `{"suite": {"report", "comparison",
/// "error"}}`, the first two as Ratio wrote them. Exit code 0 when the suite completed, 1 on a
/// package or scorer error, a baseline that does not compare or a cancelled run, 2 for usage or
/// a file that cannot be read.
async fn run_suite(client: &mut Client, args: RunArgs) -> anyhow::Result<Outcome> {
    match suite_report(client, &args).await {
        Ok(suite) => {
            let code = match suite["error"].as_str() {
                Some(error) => {
                    eprintln!("error: {error}");
                    1
                }
                None => 0,
            };
            // `commands::direct` prints the report's own text, so no number is reformatted.
            Ok(Outcome {
                json: json!({ "suite": suite }),
                code,
            })
        }
        Err((code, error)) => {
            eprintln!("error: {error:#}");
            Ok(Outcome {
                json: Value::Null,
                code,
            })
        }
    }
}

/// The finished suite's `{"report", "comparison", "error"}`, or the exit code and why not.
async fn suite_report(client: &mut Client, args: &RunArgs) -> Result<Value, (i32, anyhow::Error)> {
    let usage = |error: anyhow::Error| (2, error);
    let failed = |error: imperium_client::ClientError| (1, anyhow::Error::from(error));
    if args.harness.is_none() {
        return Err(usage(anyhow::anyhow!("--suite needs --harness")));
    }
    let protocol = client.daemon().protocol;
    if (protocol.major, protocol.minor) < SUITE_PROTOCOL {
        return Err(usage(anyhow::anyhow!(
            "the daemon is too old to run a suite: restart or upgrade the daemon"
        )));
    }
    let absolute = |path: &Option<PathBuf>| {
        path.as_ref()
            .map(|path| std::path::absolute(path).map(|path| path.display().to_string()))
            .transpose()
            .map_err(|error| usage(error.into()))
    };
    let setup = Setup::new(args).map_err(usage)?;
    let params = SessionEvalCreateParams {
        environment_id: None,
        project_dir: absolute(&args.workspace)?,
        suite: absolute(&args.suite)?,
        baseline: absolute(&args.baseline)?,
        keep_tapes: absolute(&args.keep_tapes)?,
        no_wall: args.no_wall,
        options: setup.options.clone(),
    };
    let created = client
        .call::<SessionEvalCreate>(params)
        .await
        .map_err(|error| usage(error.into()))?;
    let session_id = created.session_id;
    let deadline = std::time::Instant::now() + Duration::from_secs(args.timeout_s);
    let stopped = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    tokio::pin!(stopped);
    let ended = loop {
        let asked = client
            .call::<SessionEvalResult>(SessionEvalResultParams {
                session_id: session_id.clone(),
            })
            .await;
        match asked {
            Ok(result) => {
                if let Some(suite) = result
                    .last_reply
                    .and_then(|mut r| r.get_mut("suite").map(Value::take))
                {
                    break Ok(suite);
                }
            }
            Err(error) => break Err(failed(error)),
        }
        if std::time::Instant::now() >= deadline {
            break Err((1, anyhow::anyhow!("the suite ran past --timeout-s")));
        }
        tokio::select! {
            () = tokio::time::sleep(POLL) => {}
            () = &mut stopped => break Err((1, anyhow::anyhow!("the suite was cancelled"))),
        }
    };
    // Deleting the session stops a suite that is still going: no further run starts.
    let _ = delete(client, &session_id).await;
    ended
}

/// The daemon refused a `--sandbox require` run because there is no throwaway sandbox.
fn sandbox_unavailable(error: &ErrorObject) -> bool {
    error
        .data
        .as_ref()
        .is_some_and(|data| data["exit_reason"] == SANDBOX_UNAVAILABLE)
}

/// The result of a run refused before it started (`--sandbox require` with no throwaway
/// sandbox, or a daemon too old to keep commands off the host): no session was made and no
/// model called, so it has only these keys. Exit code 4.
fn refused(
    args: &RunArgs,
    setup: &Setup,
    message: String,
    sandbox: Value,
    started: std::time::Instant,
) -> Outcome {
    Outcome {
        json: json!({
            "schema_version": SCHEMA_VERSION,
            "mode": "run",
            "engine": engine_json(),
            "task": setup.task.json(),
            "agent": args.agent,
            "model": setup.model_json(),
            "wall_time_ms": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "exit_reason": SANDBOX_UNAVAILABLE,
            "error": message,
            "sandbox": sandbox,
        }),
        code: 4,
    }
}

/// Deletes the evaluation session: it is not kept.
async fn delete(client: &mut Client, session_id: &str) -> Result<(), imperium_client::ClientError> {
    client
        .call::<SessionDelete>(SessionDeleteParams {
            session_id: session_id.to_string(),
            remove_worktrees: false,
        })
        .await
        .map(|_| ())
}

/// How often the daemon is asked how the run stands when no event has come: the daemon is the
/// authority on how the turn ended, and a notification can be missed.
const POLL: Duration = Duration::from_secs(2);

/// Reads the session's events until the root agent's turn ends, the session pauses for a usage
/// limit, the connection fails, or `timeout_s` passes. When the events are quiet it asks the
/// daemon for the run's end.
async fn follow(client: &mut Client, session_id: &str, timeout_s: u64, log: &mut EventLog) -> End {
    let deadline = tokio::time::sleep(Duration::from_secs(timeout_s));
    tokio::pin!(deadline);
    loop {
        let received = tokio::select! {
            () = &mut deadline => return End::Timeout,
            () = tokio::time::sleep(POLL) => None,
            notification = client.next_notification() => Some(notification),
        };
        let Some(received) = received else {
            let asked = client
                .call::<SessionEvalResult>(SessionEvalResultParams {
                    session_id: session_id.to_string(),
                })
                .await;
            match asked.map(|result| result.ended) {
                Ok(Some(ended)) => return end_of(&ended),
                Ok(None) => continue,
                Err(error) => return End::Failed(error.to_string()),
            }
        };
        let notification = match received {
            Ok(notification) => notification,
            Err(error) => return End::Failed(error.to_string()),
        };
        if notification.method != SESSION_EVENT {
            continue;
        }
        let Ok(params) = serde_json::from_value::<SessionEventParams>(notification.params) else {
            continue;
        };
        if params.session_id != session_id {
            continue;
        }
        if let Some(end) = log.observe(params.agent_event) {
            return end;
        }
    }
}

/// The run's end as the daemon recorded it.
fn end_of(ended: &imperium_protocol::methods::EvalEnd) -> End {
    let message = ended.message.clone().unwrap_or_default();
    match ended.reason.as_str() {
        "completed" => End::Completed,
        "timeout" => End::Timeout,
        "paused" => End::Paused(message),
        _ => End::Failed(message),
    }
}

fn write_journal(path: &Path, events: &[AgentEvent]) -> anyhow::Result<()> {
    let mut text = String::new();
    for event in events {
        text.push_str(&serde_json::to_string(event)?);
        text.push('\n');
    }
    std::fs::write(path, text).with_context(|| format!("could not write {}", path.display()))
}

/// How the run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum End {
    Completed,
    Failed(String),
    Timeout,
    Paused(String),
}

impl End {
    fn error(&self) -> Value {
        match self {
            End::Completed | End::Timeout => Value::Null,
            End::Failed(message) | End::Paused(message) => json!(message),
        }
    }
}

fn exit_reason(end: &End, result: &EvalResult) -> &'static str {
    match end {
        End::Completed => "completed",
        End::Timeout => "timeout",
        End::Paused(_) => "rate_limited",
        End::Failed(message) => match result.ceiling.as_deref() {
            Some("cost_ceiling") => "cost_ceiling",
            Some("token_ceiling") => "token_ceiling",
            _ if message.starts_with("stopped after") && message.contains("model calls") => {
                "step_limit"
            }
            _ if result.errors.is_empty() => "error",
            _ => "model_error",
        },
    }
}

/// What the run saw happen, from the session's events.
#[derive(Debug, Default)]
struct EventLog {
    events: Vec<AgentEvent>,
    plan: Option<Plan>,
    subagents: Vec<SubagentRow>,
    notices: Vec<String>,
    compactions: u64,
    tool_calls: u64,
    failed_tool_calls: u64,
}

#[derive(Debug)]
struct SubagentRow {
    task_id: String,
    brief: String,
    model: String,
    finished: Option<(bool, String)>,
}

impl EventLog {
    /// Takes in one event and says when the root agent's turn ended.
    fn observe(&mut self, event: AgentEvent) -> Option<End> {
        let root = event.agent_id == ROOT_AGENT;
        let end = match &event.event {
            SessionEvent::PlanUpdated { plan } if root => {
                self.plan = Some(plan.clone());
                None
            }
            SessionEvent::TaskSpawned {
                task_id,
                brief,
                model,
                ..
            } => {
                self.subagents.push(SubagentRow {
                    task_id: task_id.clone(),
                    brief: brief.clone(),
                    model: model.clone(),
                    finished: None,
                });
                None
            }
            SessionEvent::TaskFinished {
                task_id,
                ok,
                report,
                ..
            } => {
                if let Some(row) = self
                    .subagents
                    .iter_mut()
                    .find(|row| row.task_id == *task_id)
                {
                    row.finished = Some((*ok, report.clone()));
                }
                None
            }
            SessionEvent::ToolFinished { ok, .. } if root => {
                self.tool_calls += 1;
                if !ok {
                    self.failed_tool_calls += 1;
                }
                None
            }
            SessionEvent::Notice { message } => {
                self.notices.push(message.clone());
                None
            }
            SessionEvent::ContextCompacted { .. } if root => {
                self.compactions += 1;
                None
            }
            SessionEvent::Paused { reason, .. } => Some(End::Paused(reason.clone())),
            SessionEvent::TurnCompleted { .. } if root => Some(End::Completed),
            SessionEvent::TurnFailed { message, .. } if root => Some(End::Failed(message.clone())),
            _ => None,
        };
        self.events.push(event);
        end
    }
}

/// The task as given: its prompt, and the file it came from.
#[derive(Debug, Clone)]
struct Task {
    id: Option<String>,
    prompt: String,
    source: String,
    raw: Option<Value>,
}

impl Task {
    /// `spec` is a JSON file when it names one that exists, otherwise the prompt itself.
    fn load(spec: &str) -> anyhow::Result<Self> {
        let path = Path::new(spec);
        if path.extension().is_some_and(|ext| ext == "json") && path.is_file() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("could not read the task {}", path.display()))?;
            let raw: Value = serde_json::from_str(&text)
                .with_context(|| format!("{} is not valid JSON", path.display()))?;
            let string = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_string);
            let prompt = ["prompt", "user_prompt", "input", "message"]
                .iter()
                .find_map(|key| string(key))
                .with_context(|| {
                    format!("{} has no `prompt` (a string) to send", path.display())
                })?;
            let id = ["id", "task_id", "name"].iter().find_map(|key| string(key));
            return Ok(Task {
                id,
                prompt,
                source: path.display().to_string(),
                raw: Some(raw),
            });
        }
        if spec.trim().is_empty() {
            bail!("--task is empty");
        }
        Ok(Task {
            id: None,
            prompt: spec.to_string(),
            source: "inline".into(),
            raw: None,
        })
    }

    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "source": self.source,
            "prompt": self.prompt,
            "raw": self.raw,
        })
    }
}

fn workflow_pack_dir(dir: &Path) -> anyhow::Result<String> {
    let invalid_utf8 = || {
        format!(
            "the workflow pack path {} is not valid UTF-8",
            dir.display()
        )
    };
    let path = dir.to_str().with_context(invalid_utf8)?;
    if path.is_empty() {
        bail!("the workflow pack path is empty");
    }

    // An absolute path is in the daemon's filesystem, regardless of the CLI's host OS.
    let has_drive_root = matches!(
        path.as_bytes(),
        [b'A'..=b'Z' | b'a'..=b'z', b':', b'/' | b'\\', ..]
    );
    if dir.is_absolute() || path.starts_with('/') || path.starts_with(r"\\") || has_drive_root {
        return Ok(path.to_owned());
    }

    let absolute = std::path::absolute(dir)
        .with_context(|| format!("the workflow pack folder {}", dir.display()))?;
    Ok(absolute.to_str().with_context(invalid_utf8)?.to_owned())
}

/// `--plugin-dir` folders as absolute paths; each must be a folder.
fn plugin_dirs(dirs: &[PathBuf]) -> anyhow::Result<Vec<String>> {
    dirs.iter()
        .map(|dir| {
            let absolute = std::path::absolute(dir)
                .with_context(|| format!("the plugin folder {}", dir.display()))?;
            if !absolute.is_dir() {
                bail!("the plugin folder {} is not a folder", absolute.display());
            }
            Ok(absolute.to_string_lossy().into_owned())
        })
        .collect()
}

/// Everything resolved from the command line before the session starts.
struct Setup {
    task: Task,
    options: EvalOptions,
}

impl Setup {
    fn new(args: &RunArgs) -> anyhow::Result<Self> {
        let printing = args.print_prompt;
        // A suite's tasks are in its own task file.
        let task = if printing || args.suite.is_some() {
            Task {
                id: None,
                prompt: String::new(),
                source: "print-prompt".into(),
                raw: None,
            }
        } else {
            Task::load(args.task.as_deref().context("--task is required")?)?
        };

        let mut eval_variant = match &args.variant {
            Some(spec) => {
                let config_dir = match &args.config_home {
                    Some(home) => Some(Paths::under(home).config_dir().to_path_buf()),
                    None => Paths::from_env()
                        .ok()
                        .map(|paths| paths.config_dir().to_path_buf()),
                };
                variant::load(spec, config_dir.as_deref())?
            }
            None => variant::baseline(),
        };
        eval_variant = variant::with_flags(eval_variant, &args.flags)?;
        if let Some(path) = &args.prompt_overlay {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("could not read the overlay {}", path.display()))?;
            eval_variant = variant::with_overlay(eval_variant, text.trim_end().to_string());
        }

        let replay: Option<Vec<EvalReply>> = if printing {
            None
        } else {
            let from_task = task
                .raw
                .as_ref()
                .filter(|raw| raw.get("subagent_replay").is_some())
                .cloned();
            match (&args.subagent_replay, from_task) {
                (Some(path), _) => Some(replay::load(path)?),
                (None, Some(raw)) => Some(replay::from_value(raw)?),
                (None, None) => None,
            }
        };

        let (base_url, model_id) = if printing {
            (
                args.root_model
                    .clone()
                    .unwrap_or_else(|| "http://print-prompt.invalid/v1".into()),
                args.model_id
                    .clone()
                    .unwrap_or_else(|| "print-prompt".into()),
            )
        } else {
            split_model(
                args.root_model
                    .as_deref()
                    .context("--root-model is required")?,
                args.model_id.as_deref(),
            )?
        };
        let api_key = match &args.api_key_env {
            Some(name) => Some(
                std::env::var(name)
                    .with_context(|| format!("the environment variable {name} is not set"))?,
            ),
            None => None,
        };

        let mut kwargs = serde_json::Map::new();
        if let Some(switch) = args.thinking {
            kwargs.insert("enable_thinking".into(), json!(switch == Switch::On));
        }
        if let Some(text) = &args.chat_template_kwargs {
            let value: Value =
                serde_json::from_str(text).context("--chat-template-kwargs is not valid JSON")?;
            let Value::Object(map) = value else {
                bail!("--chat-template-kwargs must be a JSON object");
            };
            kwargs.extend(map);
        }

        Ok(Setup {
            task,
            options: EvalOptions {
                model: EvalModel {
                    base_url,
                    model_id,
                    api_key,
                    chat_template_kwargs: (!kwargs.is_empty()).then_some(Value::Object(kwargs)),
                    local: args.local,
                    effort: args.effort.map(|effort| effort.as_str().to_string()),
                    context_tokens: args.context_tokens,
                    price_in: args.price_in,
                    price_out: args.price_out,
                },
                variant: eval_variant,
                replay,
                agent: args.agent.clone(),
                permission_mode: Some(args.permission_mode.as_str().to_string()),
                allow: args.allow.clone(),
                cost_ceiling_usd: args.cost_ceiling,
                token_ceiling: args.token_ceiling,
                timeout_s: Some(args.timeout_s),
                sandbox: args.sandbox.into(),
                sandbox_options: sandbox_options(args)?,
                harness: run_harness(args.mode, args.harness.as_deref())?,
                mode: args.mode,
                model_aliases: model_aliases(&args.model_aliases)?,
                ratio_tape: match &args.ratio_tape {
                    None => None,
                    Some(path) => {
                        let mode = EvalTapeMode::from(args.ratio_tape_mode);
                        let tape = (!mode.records()).then(|| read_tape(path)).transpose()?;
                        Some(EvalRatioTape { mode, tape })
                    }
                },
                subagent_harness: harness_spec(
                    "--subagent-harness",
                    args.subagent_harness.as_deref(),
                )?,
                force_subagent_harness: args.force_subagent_harness,
                plugin_dirs: plugin_dirs(&args.plugin_dirs)?,
                workflow_pack_dir: args
                    .workflow_pack_dir
                    .as_deref()
                    .map(workflow_pack_dir)
                    .transpose()?,
            },
        })
    }

    fn model_json(&self) -> Value {
        let model = &self.options.model;
        json!({
            "base_url": model.base_url,
            "model_id": model.model_id,
            "context_tokens": model.context_tokens,
            "effort": model.effort,
            "chat_template_kwargs": model.chat_template_kwargs,
            "price_in_usd_per_mtok": model.price_in,
            "price_out_usd_per_mtok": model.price_out,
        })
    }
}

fn variant_json(variant: &EvalVariant, config_hash: &str, warnings: &[String]) -> Value {
    json!({
        "id": variant.id,
        "description": variant.description,
        "source": variant.source,
        "config_hash": config_hash,
        "flags": variant.flags,
        "overlay": variant.overlay.is_some(),
        "warnings": warnings,
    })
}

/// `--mode` with `--harness`: chat is the native loop, so it takes no harness. Code without one
/// runs the user's code harness, which the daemon resolves (`harness.select`, else `std:default`).
fn run_harness(
    mode: Option<imperium_protocol::methods::SessionMode>,
    spec: Option<&str>,
) -> anyhow::Result<Option<String>> {
    use imperium_protocol::methods::SessionMode;
    match (mode, spec) {
        (Some(SessionMode::Chat), Some(_)) => {
            bail!("--mode chat runs the native loop: drop --harness, or use --mode code")
        }
        _ => harness_spec("--harness", spec),
    }
}

/// `--harness` or `--subagent-harness` (`flag`): a package name as given, or a `.ratio` file as an
/// absolute path (the daemon reads it, from its own working folder).
fn harness_spec(flag: &str, spec: Option<&str>) -> anyhow::Result<Option<String>> {
    let Some(spec) = spec.map(str::trim) else {
        return Ok(None);
    };
    if spec.is_empty() {
        bail!("{flag} is empty");
    }
    if spec.ends_with(".ratio") {
        let path = std::path::absolute(spec).with_context(|| format!("the harness file {spec}"))?;
        return Ok(Some(path.to_string_lossy().into_owned()));
    }
    Ok(Some(spec.to_string()))
}

/// `--model-alias <name>=<target>`; the daemon checks that every target is the run's own
/// endpoint.
fn model_aliases(list: &[String]) -> anyhow::Result<Vec<EvalModelAlias>> {
    list.iter()
        .map(|item| {
            let (name, target) = item
                .split_once('=')
                .with_context(|| format!("--model-alias {item}: give <name>=<target>"))?;
            Ok(EvalModelAlias {
                name: name.trim().to_string(),
                target: target.trim().to_string(),
            })
        })
        .collect()
}

/// The base URL and model id from `--root-model` (`<url>` or `<url>#<id>`) and `--model-id`.
fn split_model(root_model: &str, model_id: Option<&str>) -> anyhow::Result<(String, String)> {
    let (url, inline) = match root_model.split_once('#') {
        Some((url, id)) => (url, Some(id)),
        None => (root_model, None),
    };
    let id = model_id
        .or(inline)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .context("give the model id: --model-id <id>, or --root-model <base-url>#<id>")?;
    if !url.starts_with("http://") && !url.starts_with("https://") {
        bail!("--root-model must be an http or https base URL such as http://127.0.0.1:8080/v1");
    }
    Ok((url.to_string(), id.to_string()))
}

/// The root agent's conversation as the model last read it, plus the reply it got.
fn transcript(result: &EvalResult) -> Value {
    let Some(last) = &result.last_request else {
        return json!([]);
    };
    let mut messages = last.messages.clone();
    if let Some(reply) = &result.last_reply {
        messages.push(reply.clone());
    }
    Value::Array(messages)
}

fn final_reply(result: &EvalResult) -> Value {
    result
        .last_reply
        .as_ref()
        .and_then(|reply| reply.get("content"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn ledger_json(ledger: &imperium_protocol::methods::EvalLedger, priced: bool) -> Value {
    json!({
        "model_calls": ledger.calls,
        "prompt_tokens": ledger.prompt_tokens,
        "completion_tokens": ledger.completion_tokens,
        "cached_tokens": ledger.cached_tokens,
        "cost_usd": if priced { json!(ledger.cost_usd) } else { Value::Null },
    })
}

fn total_ledger(result: &EvalResult, priced: bool) -> Value {
    let (root, subagents) = (&result.root, &result.subagents);
    ledger_json(
        &imperium_protocol::methods::EvalLedger {
            calls: root.calls + subagents.calls,
            prompt_tokens: root.prompt_tokens + subagents.prompt_tokens,
            completion_tokens: root.completion_tokens + subagents.completion_tokens,
            cached_tokens: root.cached_tokens + subagents.cached_tokens,
            cost_usd: root.cost_usd + subagents.cost_usd,
        },
        priced,
    )
}

fn subagents_json(log: &EventLog, result: &EvalResult) -> Value {
    Value::Array(
        log.subagents
            .iter()
            .map(|row| {
                let recorded = result
                    .answered
                    .iter()
                    .find(|answer| answer.task_id == row.task_id);
                let (ok, report) = match (recorded, &row.finished) {
                    (Some(answer), _) => (Some(answer.ok), Some(answer.report.clone())),
                    (None, Some((ok, report))) => (Some(*ok), Some(report.clone())),
                    (None, None) => (None, None),
                };
                json!({
                    "task_id": row.task_id,
                    "brief": row.brief,
                    "model": row.model,
                    "source": if recorded.is_some() { "replay" } else { "model" },
                    "role": recorded.map(|answer| answer.role),
                    "recording": recorded.and_then(|answer| answer.reply),
                    "ok": ok,
                    "report": report,
                })
            })
            .collect(),
    )
}

fn engine_json() -> Value {
    json!({
        "imperium_version": env!("IMPERIUM_BUILD_VERSION_STRING"),
        "protocol_version": PROTOCOL_VERSION.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_daemon_older_than_the_flag_is_refused() {
        let older = imperium_protocol::ProtocolVersion {
            major: 0,
            minor: ESCALATION_FLAG_PROTOCOL.minor - 1,
        };
        assert!(!reads_escalation_flag(older));
        assert!(reads_escalation_flag(PROTOCOL_VERSION));
    }

    #[test]
    fn the_escalation_object_is_present_when_nothing_is_bound() {
        let unbound = escalation_json(false, true, &[]);
        assert_eq!(unbound["enabled"], false);
        assert_eq!(unbound["mode"], json!(SessionMode::Code));
        // Asked for in chat mode: nothing escalates.
        assert_eq!(escalation_json(true, false, &[])["enabled"], false);
        assert_eq!(escalation_json(true, true, &[])["enabled"], true);
    }

    #[test]
    fn a_runs_mode_and_harness_must_agree() {
        use imperium_protocol::methods::SessionMode::{Chat, Code};
        assert_eq!(run_harness(None, None).unwrap(), None);
        assert_eq!(run_harness(Some(Chat), None).unwrap(), None);
        assert_eq!(
            run_harness(Some(Code), Some("consul")).unwrap().as_deref(),
            Some("consul")
        );
        assert_eq!(
            run_harness(None, Some("consul")).unwrap().as_deref(),
            Some("consul")
        );
        assert!(run_harness(Some(Chat), Some("consul")).is_err());
        assert_eq!(run_harness(Some(Code), None).unwrap(), None);
    }

    #[test]
    fn daemon_absolute_workflow_pack_paths_are_forwarded_verbatim() {
        for path in [
            "/daemon-only/./workflow-pack",
            r"C:\daemon-only\..\workflow-pack",
            "d:/daemon-only/workflow-pack",
            r"\\?\D:\daemon-only\workflow-pack",
            r"\\host\share\workflow-pack",
        ] {
            assert_eq!(workflow_pack_dir(Path::new(path)).unwrap(), path);
        }
    }

    #[test]
    fn relative_workflow_pack_paths_use_the_cli_working_directory() {
        let path = Path::new("workflow-packs").join("local");
        let expected = std::env::current_dir().unwrap().join(&path);
        assert_eq!(
            workflow_pack_dir(&path).unwrap(),
            expected.to_str().unwrap()
        );
    }

    #[test]
    fn empty_workflow_pack_paths_are_rejected() {
        let error = workflow_pack_dir(Path::new("")).unwrap_err();
        assert!(error.to_string().contains("empty"));
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn non_utf8_workflow_pack_paths_are_rejected() {
        #[cfg(unix)]
        let path = {
            use std::os::unix::ffi::OsStrExt;
            std::ffi::OsStr::from_bytes(b"/daemon-only/\xff").to_owned()
        };
        #[cfg(windows)]
        let path = {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800])
        };

        let error = workflow_pack_dir(Path::new(&path)).unwrap_err();
        assert!(error.to_string().contains("not valid UTF-8"));
    }

    #[test]
    fn the_model_comes_from_the_url_fragment_or_the_flag() {
        assert_eq!(
            split_model("http://h/v1#m", None).unwrap(),
            ("http://h/v1".to_string(), "m".to_string())
        );
        assert_eq!(
            split_model("http://h/v1#a", Some("b")).unwrap().1,
            "b".to_string()
        );
        assert!(split_model("http://h/v1", None).is_err());
        assert!(split_model("ftp://h#m", None).is_err());
    }

    #[test]
    fn the_old_daemon_refusal_reads_as_one_sentence() {
        let old = imperium_protocol::ProtocolVersion {
            major: 0,
            minor: 90,
        };
        let required = imperium_protocol::methods::EVAL_SANDBOX_RUN_PROTOCOL;
        assert_eq!(
            old_daemon_message(old),
            format!(
                "the daemon speaks protocol 0.90, older than {}.{}, and does not read the --sandbox-* options: restart or upgrade the daemon",
                required.major, required.minor
            )
        );
    }

    fn parsed(extra: &[&str]) -> RunArgs {
        #[derive(clap::Parser)]
        struct Cli {
            #[command(flatten)]
            run: RunArgs,
        }
        let mut argv = vec![
            "x",
            "--headless",
            "--task",
            "t",
            "--workspace",
            ".",
            "--root-model",
            "http://h/v1#m",
        ];
        argv.extend_from_slice(extra);
        <Cli as clap::Parser>::try_parse_from(argv).unwrap().run
    }

    #[test]
    fn the_later_harness_options_ask_for_a_daemon_that_knows_them() {
        let asks = |extra: &[&str]| {
            let setup = Setup::new(&parsed(extra)).unwrap();
            needs_complete_harnesses(&setup.options)
        };
        assert!(!asks(&[]));
        assert!(!asks(&["--harness", "consul", "--flag", "max_steps=3"]));
        assert!(asks(&["--subagent-harness", "native"]));
        assert!(asks(&["--harness", "consul", "--flag", "ratio.steps=1000"]));
        let tape = |mode| {
            let on = ["--harness", "consul", "--ratio-tape", "t.jsonl"];
            asks(&[&on[..], &["--ratio-tape-mode", mode][..]].concat())
        };
        assert!(!tape("record"));
        assert!(tape("full"));
    }

    #[test]
    fn the_endpoint_key_variable_is_not_passed_to_commands() {
        let args = parsed(&["--api-key-env", "LLM_CRED", "--sandbox-env", "llm_cred"]);
        let error = sandbox_options(&args).unwrap_err().to_string();
        assert_eq!(
            error,
            "--sandbox-env llm_cred is the variable --api-key-env reads the endpoint's key from: a command in the sandbox does not get it"
        );
        // Another variable is still passed.
        let args = parsed(&["--api-key-env", "LLM_CRED", "--sandbox-env", "OTHER_VAR"]);
        assert!(sandbox_options(&args).is_ok());
    }
}
