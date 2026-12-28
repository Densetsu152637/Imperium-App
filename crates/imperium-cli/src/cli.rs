//! The command line: the `imperium` parser and its top-level subcommands. Each group's own
//! subcommands are defined, with the code that runs them, in `commands/<group>.rs`.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::commands::agents::AgentsCommand;
use crate::commands::api::ApiCommand;
use crate::commands::approvals::ApprovalsCommand;
use crate::commands::auto_mode::AutoModeCommand;
use crate::commands::cas::CasCommand;
use crate::commands::cloud::CloudCommand;
use crate::commands::config::ConfigCommand;
use crate::commands::daemon::DaemonCommand;
use crate::commands::env::EnvCommand;
use crate::commands::harness::HarnessCommand;
use crate::commands::hooks::HooksCommand;
use crate::commands::limits::LimitsCommand;
use crate::commands::lookup::LookupCommand;
use crate::commands::mcp::McpCommand;
use crate::commands::media::MediaCommand;
use crate::commands::memory::MemoryCommand;
use crate::commands::models::ModelsCommand;
use crate::commands::mods::ModsCommand;
use crate::commands::pack::PackCommand;
use crate::commands::permissions::PermissionsCommand;
use crate::commands::phone::PhoneCommand;
use crate::commands::pr::PrCommand;
use crate::commands::project::ProjectCommand;
use crate::commands::remote::RemoteCommand;
use crate::commands::runtime::RuntimeCommand;
use crate::commands::sandbox::SandboxCommand;
use crate::commands::schedule::ScheduleCommand;
use crate::commands::secret::SecretCommand;
use crate::commands::server::ServerCommand;
use crate::commands::session::SessionCommand;
use crate::commands::signing::SigningCommand;
use crate::commands::team::TeamCommand;
use crate::commands::update::UpdateArgs;
use crate::commands::workflow::WorkflowCommand;
use crate::commands::workspaces::WorkspacesCommand;
use crate::plugins;
use crate::search::SearchCommand;

/// The release tag and short commit this build came from, as `--version` prints them
/// (`0.2.281-experimental (223a0d02)`; `0.2.0-dev (<commit or unknown>)` for a local build).
pub(crate) const BUILD_VERSION: &str = env!("IMPERIUM_BUILD_VERSION_STRING");

/// Command-line client for the Imperium daemon.
#[derive(Debug, Parser)]
#[command(name = "imperium", version = BUILD_VERSION)]
pub(crate) struct Cli {
    /// Talk to a remote daemon connected with `imperium remote connect`.
    #[arg(long, global = true)]
    pub(crate) remote: Option<String>,
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Check that imperium-core is running and measure a round trip.
    Ping,
    /// Chat with an agent in an environment or a project folder.
    Chat {
        /// Environment (name or id) the agent works in: all its folders are open to it. With
        /// neither this nor --project, the session starts in the built-in Home environment.
        #[arg(long, conflicts_with = "project")]
        env: Option<String>,
        /// Project folder the agent works in (its environment, made if needed); `--project .`
        /// is the current directory.
        #[arg(long)]
        project: Option<PathBuf>,
        /// Model as `<endpoint>:<model>` or a model table id; defaults to `models.default`.
        #[arg(long)]
        model: Option<String>,
        /// After each turn, print one line on how full the model's context is (type /context
        /// for the full breakdown at any time).
        #[arg(long)]
        context: bool,
        /// Start on git worktrees: each folder in a git repository gets a new worktree on a new
        /// branch (`imperium/<session id>`, or the branch given).
        #[arg(long, value_name = "BRANCH", num_args = 0..=1, default_missing_value = "")]
        worktree: Option<String>,
        /// Narrow the session to one folder inside the environment's folders (absolute, or
        /// relative to its first folder): the only folder the agent can use.
        #[arg(long, value_name = "FOLDER", conflicts_with = "worktree")]
        subfolder: Option<String>,
        /// Mount the session's folders read-only: the agent reads but never writes there, and
        /// commands run only under isolation.tier = os or container.
        #[arg(long, conflicts_with = "worktree")]
        read_only: bool,
        /// Print a thinking model's reasoning as it streams. Without it a run of thinking is one
        /// line, `thinking… (10 seconds)`.
        #[arg(long)]
        show_thinking: bool,
        /// The session's mode: `chat` runs the native loop; `code` runs your Ratio code harness
        /// (`harness.select`, else `std:default`; needs `ratio.enabled`). Without it: chat in
        /// Home, code in any other environment when `ratio.enabled` is on, else chat. Switch
        /// later with `/mode chat` or `/mode code`.
        #[arg(long, value_name = "MODE")]
        mode: Option<imperium_protocol::methods::SessionMode>,
    },
    /// Manage sessions (also `sessions`).
    #[command(alias = "sessions")]
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Inspect configuration.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Install and update UI mods, asking you to approve the permissions they request.
    Mods {
        #[command(subcommand)]
        command: ModsCommand,
    },
    /// Plugin marketplaces and plugins: browse, install, update, and turn them on or off.
    /// Approving a plugin that runs code (hooks or servers) happens only in the desktop app.
    Plugin {
        #[command(subcommand)]
        command: plugins::PluginCommand,
    },
    /// Manage secrets in the OS keychain (an encrypted file where there is none).
    Secret {
        #[command(subcommand)]
        command: SecretCommand,
    },
    /// Local models: the configured model folders, and downloads from Hugging Face.
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },
    /// Your global memories. (An environment's notes are its Memory.md.)
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// The OpenAI-compatible API other tools use your models through.
    Api {
        #[command(subcommand)]
        command: ApiCommand,
    },
    /// Paired phones.
    Phone {
        #[command(subcommand)]
        command: PhoneCommand,
    },
    /// The machine pool: pair your own computers on your local network, see and revoke them, and let this one take work.
    #[cfg(feature = "pool")]
    Pool {
        #[command(subcommand)]
        command: crate::pool::PoolCommand,
    },
    /// Imperium Cloud: one key and one prepaid balance for hosted models (optional).
    Cloud {
        #[command(subcommand)]
        command: CloudCommand,
    },
    /// Remote hosts: over SSH, or a server's TLS listener.
    Remote {
        #[command(subcommand)]
        command: RemoteCommand,
    },
    /// The server package: facts about this machine's server daemon.
    Server {
        #[command(subcommand)]
        command: ServerCommand,
    },
    /// The daemon itself.
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Resource caps on every process Imperium starts.
    Limits {
        #[command(subcommand)]
        command: LimitsCommand,
    },
    /// Approve the hooks whose explicit allow may skip a question.
    #[command(hide = true)]
    Hooks {
        #[command(subcommand)]
        command: HooksCommand,
    },
    /// What agents may do without asking: how saved permission rules convert to Claude Code's
    /// rule lists.
    Permissions {
        #[command(subcommand)]
        command: PermissionsCommand,
    },
    /// The rules version 2 of the auto-mode classifier judges by, as JSON.
    AutoMode {
        #[command(subcommand)]
        command: AutoModeCommand,
    },
    /// The throwaway sandbox: run one command in a disposable copy of a folder.
    Sandbox {
        #[command(subcommand)]
        command: SandboxCommand,
    },
    /// Environments: named sets of folders sessions work in.
    Env {
        #[command(subcommand)]
        command: EnvCommand,
    },
    /// Environments' working folders: each one's `Memory.md` and its sessions' scratch folders.
    Workspaces {
        #[command(subcommand)]
        command: WorkspacesCommand,
    },
    /// Project agents.
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    /// Requests from unattended work (such as auto-fix pushes) waiting for a yes or no.
    Approvals {
        #[command(subcommand)]
        command: ApprovalsCommand,
    },
    /// Pull requests bound to sessions: what the desktop's pull-request card shows.
    Pr {
        #[command(subcommand)]
        command: PrCommand,
    },
    /// Scheduled tasks the daemon runs.
    Schedule {
        #[command(subcommand)]
        command: ScheduleCommand,
    },
    /// Workflow packs and context retrieval.
    #[command(alias = "workflows")]
    Workflow {
        #[command(subcommand)]
        command: WorkflowCommand,
    },
    /// Policy pack updates: fetch a pack from a source you added, read what changed in plain
    /// words, and accept or reject it. Nothing is applied until you accept.
    Pack {
        #[command(subcommand)]
        command: PackCommand,
    },
    /// Inference runtimes.
    Runtime {
        #[command(subcommand)]
        command: RuntimeCommand,
    },
    /// Web search on this computer: SearXNG, run by Imperium.
    Search {
        #[command(subcommand)]
        command: SearchCommand,
    },
    /// Serve the Claude harness: an MCP server on standard input and output that lets an
    /// external agent such as Claude Code start sessions, follow them and answer their
    /// permission requests through this daemon. Register it in `.mcp.json`. With `--tools` it
    /// serves Imperium's own tools instead (files, search, web, memory), each run in an
    /// Imperium session under the user's permission rules.
    McpServe {
        /// Serve Imperium's own tools to the caller instead of driving sessions.
        #[arg(long)]
        tools: bool,
        /// With --tools: the environment (name or id) the tools work in; default Home.
        #[arg(long, requires = "tools", conflicts_with_all = ["project_dir", "session"])]
        environment: Option<String>,
        /// With --tools: a folder to work in instead of an environment.
        #[arg(long, requires = "tools", conflicts_with = "session")]
        project_dir: Option<PathBuf>,
        /// With --tools: run the calls in this existing session instead of starting one.
        #[arg(long, requires = "tools")]
        session: Option<String>,
        /// With --tools: the model of the session this starts (the tools never call it).
        #[arg(long, requires = "tools")]
        model: Option<String>,
        /// With --tools: also offer the tools that write files, run commands or save memory.
        /// Each still asks under the session's permission mode.
        #[arg(long, requires = "tools")]
        allow_write: bool,
        /// With --tools: seconds a permission request waits for you before it is refused; 0
        /// refuses at once (use it when nobody is watching).
        #[arg(long, requires = "tools", default_value_t = 120)]
        approval_timeout_s: u64,
        /// Offer the model tools that spend bandwidth or disk (download_model, remove_model);
        /// without it they say how to turn them on. Not with --tools.
        #[arg(long, conflicts_with = "tools")]
        allow_models: bool,
        /// Serve over HTTP on 127.0.0.1 at this port (0 picks one) instead of standard input and
        /// output. Every request needs the bearer token in the file whose path is printed.
        #[arg(long, value_name = "PORT")]
        http: Option<u16>,
    },
    /// Remote MCP servers that use OAuth: sign in and out.
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// Named agents: subagents defined by Markdown files that the root agent can delegate to.
    Agents {
        #[command(subcommand)]
        command: AgentsCommand,
    },
    /// Ratio harnesses: list the packages and profiles a session can run, check one, run its
    /// tests, or replay a session's recorded turn. Read-only: packages are files under your
    /// configuration's harnesses folder.
    Harness {
        #[command(subcommand)]
        command: HarnessCommand,
    },
    /// Run one task through the real agent loop without the daemon or the desktop, against any
    /// OpenAI-compatible model endpoint, and print the result (transcript, plan, token and
    /// cost ledger, exit reason) as JSON: the harness evaluations run through. With
    /// `--print-prompt` it prints the resolved system prompt and tool schemas instead, without
    /// calling a model. Exit code 0 when the agent finished its turn, 3 when the run stopped
    /// early (a ceiling, the step limit, a timeout or a model error), 4 when `--sandbox
    /// require` found no throwaway sandbox, 1 when it could not run. A headless run never starts
    /// a command on this machine.
    Run(Box<imperium_cli::eval::RunArgs>),
    /// CPU, GPU, RAM, and VRAM usage, the local models loaded, and the endpoints sessions use.
    Resources {
        /// Keep printing a fresh snapshot every two seconds until Ctrl+C.
        #[arg(long)]
        watch: bool,
    },
    /// Manage the offline lookup packs.
    Lookup {
        #[command(subcommand)]
        command: LookupCommand,
    },
    /// Set up the exact calculator.
    Cas {
        #[command(subcommand)]
        command: CasCommand,
    },
    /// Set up local media tools.
    Media {
        #[command(subcommand)]
        command: MediaCommand,
    },
    /// Name the signers of session bundles.
    Signing {
        #[command(subcommand)]
        command: SigningCommand,
    },
    /// Share settings with a team.
    Team {
        #[command(subcommand)]
        command: TeamCommand,
    },
    /// Check for and install a newer Imperium.
    Update(UpdateArgs),
    /// Show the daemon's pet in this terminal, in step with the desktop: `p` pats it, `h` hides
    /// or shows it, `q` leaves (where keys are read a line at a time, press Enter after each).
    /// When the output is not a terminal, one line is printed for each change.
    Pet(imperium_cli::pet::PetArgs),
}
