use super::*;

method!(
    /// `session.export`: a session's transcript, read from its journal, so it works for running
    /// and archived sessions alike: messages, tool calls with their arguments and results, the
    /// subagent task tree with each subagent's own log, and the files agents attached or created.
    pub SessionExport("session.export"): SessionExportParams => SessionExportResult
);

wire_copy!(
    /// The formats `session.export` writes.
    #[serde(rename_all = "snake_case")]
    pub enum ExportFormat {
        /// Readable text, for sharing or reading offline.
        Markdown,
        /// The same transcript as a structured document, for tools.
        Json,
    }
);

wire!(
    pub struct SessionExportParams {
        pub session_id: String,
        pub format: ExportFormat,
        /// Include each subagent's own log under the task that started it; `true` when left out.
        /// Off, subagents appear only as tasks with their briefs and reports.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub include_subagents: Option<bool>,
    }
);

wire!(
    pub struct SessionExportResult {
        pub format: ExportFormat,
        /// A file name to save it under, such as `fix-the-parser.md`.
        pub filename: String,
        /// The transcript as text (a JSON document for `json`).
        pub content: String,
        /// Set when the transcript looks like it holds a credential. Exports are verbatim: they
        /// include whatever the agents read and ran, so check before sharing one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub warning: Option<String>,
    }
);

wire_default!(
    /// What the redaction pass over a session's shared data leaves in. Every field left out redacts.
    pub struct RedactionOptions {
        /// Keep the user's name, this computer's name and email addresses.
        #[serde(default)]
        pub keep_personal: bool,
        /// Keep the memory blocks that were added to messages.
        #[serde(default)]
        pub keep_memories: bool,
        /// Binary artefacts to include, by the name they were given: they are not redacted, only
        /// refused when their bytes hold a known secret.
        #[serde(default)]
        pub include_binary: Vec<String>,
        /// Findings to leave as they are, by the `id` of their span in a dry run. Naming a `certain`
        /// one fails the call.
        #[serde(default)]
        pub keep: Vec<String>,
    }
);

wire_copy!(
    /// What kind of text the redaction pass replaced.
    #[derive(PartialOrd, Ord)]
    #[serde(rename_all = "snake_case")]
    pub enum RedactionClass {
        /// A secret the daemon knows, or text with a credential's shape.
        Secret,
        /// Credentials sent to a server: in a URL, or an `Authorization` header.
        Remote,
        /// A folder of this computer.
        Path,
        /// The user's name, this computer's name or an email address.
        Personal,
        /// Saved memories added to a message.
        Memory,
    }
);

wire_copy!(
    /// How sure a replacement is.
    #[derive(PartialOrd, Ord)]
    #[serde(rename_all = "snake_case")]
    pub enum RedactionStrength {
        /// Known to be what its class says.
        Certain,
        /// Only looks like it could be.
        Heuristic,
    }
);

wire!(
    /// How many stretches of text of one class and strength were replaced.
    pub struct RedactionCount {
        pub class: RedactionClass,
        pub strength: RedactionStrength,
        pub count: u32,
    }
);

wire!(
    /// One replaced stretch of text, in a dry run. It never holds the text that was replaced.
    pub struct RedactionSpan {
        /// Names the finding in `keep`: the same for the same text anywhere in the session, and only
        /// while the session is as it was. Empty from a daemon that does not name findings, and such
        /// a finding cannot be kept.
        #[serde(default)]
        pub id: String,
        /// Where it was, such as `event 12` or `artefact notes.txt`.
        pub place: String,
        pub class: RedactionClass,
        pub strength: RedactionStrength,
        /// What it was, such as `a GitHub token` or `the home folder`.
        pub what: String,
        /// Up to 40 characters before it, themselves redacted.
        pub before: String,
        /// Up to 40 characters after it, themselves redacted.
        pub after: String,
    }
);

wire!(
    /// What the redaction pass did with one artefact.
    pub struct RedactionArtefact {
        /// Its name, replaced by `artefact-<n>` when the name itself held something to redact.
        pub name: String,
        /// Not text, so its content is not redacted.
        pub binary: bool,
        pub included: bool,
        /// Why it was left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub reason: Option<String>,
    }
);

wire!(
    /// What the redaction pass over a session's shared data replaced. It names kinds, places and
    /// secrets' names, never a secret.
    pub struct RedactionReport {
        pub counts: Vec<RedactionCount>,
        pub artefacts: Vec<RedactionArtefact>,
        /// The names of stored secrets too short to search for: they may still be in the text.
        pub too_short: Vec<String>,
        /// Every replacement, in a dry run; empty otherwise.
        pub spans: Vec<RedactionSpan>,
        /// How long the pass took.
        #[ts(type = "number")]
        pub duration_ms: u64,
    }
);

method!(
    /// `session.search`: searches what was said and done in sessions, running and archived. The
    /// daemon indexes session journals in the background; ranking is by keyword, fused with vector
    /// similarity when `memory.embedding_model` is set (see docs/17-memory.md#session-search).
    pub SessionSearch("session.search"): SessionSearchParams => SessionSearchResult
);

wire_default!(
    pub struct SessionSearchParams {
        pub query: String,
        /// Only sessions in this environment; every session when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        /// `true`: archived sessions only; `false`: running ones only; left out: both.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub archived: Option<bool>,
        /// At most this many hits (one per session); 20 when left out, at most 100.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub limit: Option<u32>,
    }
);

wire_float!(
    pub struct SessionSearchResult {
        /// The best match in each matching session, best first.
        pub hits: Vec<SessionSearchHit>,
        /// Ranking used vector similarity as well as keywords.
        pub semantic: bool,
    }
);

wire_float!(
    pub struct SessionSearchHit {
        pub session_id: String,
        pub title: String,
        #[serde(default)]
        pub environment_id: Option<String>,
        #[serde(default)]
        pub archived: bool,
        /// What matched: `user`, `assistant`, `tool`, `task`, `report`, or `title`.
        pub kind: String,
        /// The index in the session's `session.subscribe` history of the event the match starts
        /// at, to open the session there.
        #[ts(type = "number")]
        pub event_index: u32,
        /// When that event happened, in milliseconds since the Unix epoch.
        #[serde(default)]
        #[ts(type = "number | null")]
        pub at_ms: Option<u64>,
        /// An excerpt around the match.
        pub snippet: String,
        /// Matched words in `snippet` as `[start, end)` UTF-16 offsets (JavaScript string indexes).
        pub highlights: Vec<SearchHighlight>,
        pub score: f64,
        /// Other matches in the same session.
        #[serde(default)]
        pub more: u32,
        /// Found by meaning, without the query's words.
        #[serde(default)]
        pub semantic: bool,
    }
);

wire_copy!(
    pub struct SearchHighlight {
        pub start: u32,
        pub end: u32,
    }
);

wire!(
    /// An explicit, expiring approval for narrowly scoped actions in one local session.
    #[serde(deny_unknown_fields)]
    pub struct PermissionEnvelope {
        /// Exact paths relative to the working folder. A trailing slash grants a subtree.
        #[serde(default)]
        pub paths: Vec<String>,
        /// Exact foreground command lines.
        #[serde(default)]
        pub commands: Vec<String>,
        /// Git verbs the approved command lines may use.
        #[serde(default)]
        pub git_actions: Vec<String>,
        /// The time after which this approval cannot be used.
        #[ts(type = "number")]
        pub expires_at_ms: u64,
    }
);

/// The first protocol whose daemon reads [`SessionCreateParams::escalation`].
pub const ESCALATION_FLAG_PROTOCOL: crate::ProtocolVersion = crate::ProtocolVersion {
    major: 0,
    minor: 131,
};

wire_default!(
    pub struct SessionCreateParams {
        /// The environment the session works in: its folders are the sandbox, the first is the
        /// working directory. Give this or `project_dir`; with neither, the session starts in the
        /// built-in Home environment.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment_id: Option<String>,
        /// Absolute path of a folder to work in, for clients that predate environments. It maps to
        /// the environment whose first folder it is, created (named after the folder) if needed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub project_dir: Option<String>,
        /// A model table id or `<endpoint>:<model>`; defaults to `models.default` from the
        /// configuration. With neither, the session is still created, without a model: messages
        /// sent to it wait (status `needs_model`) until `session.control` `set_model` gives it one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub model: Option<String>,
        /// Start on git worktrees: every folder of the environment that is in a git repository is
        /// replaced by a new worktree on a new branch (`imperium/<session id>` unless
        /// `worktree_branch` names one). Other folders are used as they are. Local folders only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub worktree: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub worktree_branch: Option<String>,
        /// Narrow the session to one folder inside the environment's folders: an absolute path, or
        /// a path relative to the first folder. The folder is then the session's only folder and
        /// working directory; the environment's other folders are closed to it. Not with
        /// `worktree`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub subfolder: Option<String>,
        /// Mount the session's folders read-only: its file tools read and list but never write,
        /// edit or delete there (its scratch folder stays writable), and commands run only under a
        /// tier that can keep them from writing there (`os` and `container`; tier 0 refuses them).
        /// Not with `worktree`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub read_only: Option<bool>,
        /// The harness the root agent runs: `native`, a harness profile, a package (`consul`,
        /// `user:consul`) or the absolute path of a `.ratio` file; unset, `harness.select`. Pinned
        /// at creation (`SessionSummary.harness`). Needs `ratio.enabled` in the user's own
        /// configuration. The user selects any; a paired phone, a remote TLS client and a server's
        /// client only one the computer accepts (`profile.remote`); others none (`-32005`). Added
        /// in 0.103.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        #[serde(rename = "profile", alias = "harness")]
        pub harness: Option<String>,
        /// Ask for the session's caller key (`SessionCreateResult.caller_key`): the right to allow
        /// this session's permission requests, and only this session's, from any later connection
        /// that presents it with `session.respond`. It is given only to a creating connection that
        /// is a process of the user's own on the local socket (the person check every grant passes),
        /// never on a server, to a paired device, over loopback TCP or to a process an agent ran;
        /// otherwise the session is created without one and a warning says why. Added in 0.109.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub caller_key: Option<bool>,
        /// An optional pre-approval from the local creator, scoped to this session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub permission_envelope: Option<PermissionEnvelope>,
        /// A single-use approval ID from `session.prepare_envelope`, bound to `project_dir`.
        /// Requires the local user and cannot be combined with `permission_envelope`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub permission_envelope_ref: Option<String>,
        /// With `project_dir`: an environment made for the folder (none had it as its working
        /// directory) is temporary (`EnvironmentInfo.temporary`). An environment that already
        /// had the folder is used as it is and stays the user's. Added in 0.110.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub temporary_environment: Option<bool>,
        /// The session is this connection's task: when the connection ends, the daemon archives
        /// the session once it has nothing left to do (idle, or its turn failed with nobody to
        /// answer; a session waiting on a permission, a question or a usage limit waits until its
        /// turn is over), after a short grace in which a client that connected again may claim it
        /// back with `session.control` `release_on_idle`. Only a session in a temporary
        /// environment is archived this way, which deletes the environment's record with the last
        /// of them; a session in the user's own environment is never touched. Survives the client
        /// being killed, which no end-of-input handling can. Added in 0.110.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub release_on_idle: Option<bool>,
        /// The session's mode: `chat` runs the native loop, `code` the harness `harness.select`
        /// names (else `std:default`; needs `ratio.enabled`). Unset, the default of the
        /// environment: chat in Home, code in any other environment when `ratio.enabled` allows,
        /// else chat. A resumed session keeps its recorded mode. With `harness`, the two must
        /// agree. Added in 0.120.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub mode: Option<SessionMode>,
        /// With `worktree: true`: when no worktree can be made (`worktrees.mode` is `off`, or no
        /// folder is in a git repository), refuse the request before a session, an environment or a
        /// folder is created, instead of sharing the folders. Ignored without `worktree: true`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub worktree_strict: Option<bool>,
        /// Allow this run to escalate to Consul (`--escalation`); absent is off. A client sends it only
        /// to a daemon of [`ESCALATION_FLAG_PROTOCOL`] or later.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub escalation: Option<bool>,
    }
);

wire!(
    pub struct SessionCreateResult {
        pub session_id: String,
        /// `None` when no model was given and `models.default` is not set.
        pub model: Option<String>,
        pub isolation: String,
        /// The notice of [`super::SessionSummary::isolation_notice`]: the session's commands run with
        /// the user's own rights because the OS sandbox is not available here. Clients print it as a
        /// warning. Added in 0.121.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub isolation_notice: Option<String>,
        /// The environment the session works in.
        #[serde(default)]
        pub environment_id: Option<String>,
        /// The session's folders, the working directory first.
        #[serde(default)]
        pub folders: Vec<String>,
        /// The worktrees it was started on.
        #[serde(default)]
        pub worktrees: Vec<SessionWorktree>,
        /// What the daemon changed about the request, such as `worktree: true` shared the folders
        /// because `worktrees.mode` is `off`.
        #[serde(default)]
        pub warnings: Vec<String>,
        /// The caller key `caller_key: true` asked for, when it was given: a secret the creator
        /// keeps and never shows, and presents as `SessionRespondParams.caller_key`. Added in 0.109.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub caller_key: Option<String>,
        /// Audit identifier for the envelope when the daemon bound it to this session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub permission_envelope_id: Option<String>,
    }
);

wire!(
    /// An environment: a named set of folders sessions work in. The folders are the sandbox the
    /// agent's tools may use; the first is the working directory.
    pub struct EnvironmentInfo {
        pub id: String,
        pub name: String,
        /// A glyph name for the interface's icon, such as `code`; the interface picks one if unset.
        #[serde(default)]
        pub icon: Option<String>,
        /// The icon's tile colour, such as `#2f6fdb`.
        #[serde(default)]
        pub color: Option<String>,
        /// Absolute folder paths, the working directory first. For a remote runtime they are paths
        /// inside it.
        pub folders: Vec<String>,
        /// Pinned environments are listed first.
        #[serde(default)]
        pub pinned: bool,
        /// Where the environment's file and command tools run.
        #[serde(default)]
        pub runtime: EnvironmentRuntime,
        /// Deprecated (since protocol 0.22, removed in a later version): whether the environment has any
        /// persistent agent. Read-only in effect: derived from `agents`.
        #[serde(default)]
        pub persistent_agent: bool,
        /// The environment's default pet (an installed pet's id) for the nursery; none lets the
        /// nursery decide.
        #[serde(default)]
        pub pet: Option<String>,
        /// Deprecated (since protocol 0.22, removed in a later version): the first agent's session id.
        #[serde(default)]
        pub agent_session_id: Option<String>,
        /// The environment's persistent agents, none unless created (`environments.agent_create`).
        #[serde(default)]
        pub agents: Vec<crate::agents::EnvironmentAgent>,
        /// Paths outside the folders the tools may use, and allow / ask / deny rules, for this
        /// environment's sessions (on top of the global ones).
        #[serde(default)]
        pub permissions: crate::permissions::PermissionSet,
        /// Whether sessions also get the git worktrees of the repositories its local folders are
        /// in (the ones `git worktree list` shows, including ones added while a session runs), as
        /// writable as the folders. On unless turned off. Sessions started on their own worktree
        /// (`session.create` `worktree`) and remote runtimes do not get them.
        #[serde(default = "yes")]
        pub project_worktrees: bool,
        /// This environment's own folder for its sessions' git worktrees, as
        /// `<folder>/<repo>/<branch>`, overriding `worktrees.*`. None: the global `worktrees.*`
        /// applies.
        #[serde(default)]
        pub worktree_dir: Option<String>,
        /// The built-in Home environment: always present, listed first, never deleted, and the
        /// default for a session started with no environment or project chosen. It has no project
        /// folders unless the user adds some; its sessions work in their scratch folders.
        #[serde(default)]
        pub builtin: bool,
        /// Which plugins this environment turns on or off, and its plugin suggestions' state.
        #[serde(default)]
        pub plugins: EnvironmentPlugins,
        /// Made for one agent task by the MCP harness (`session.create` `temporary_environment`, or
        /// `environments.create` `temporary`): the daemon deletes the record, and only the record,
        /// when its last session is archived or deleted, and at start when no session is left
        /// in it. The user's own environments are never temporary. Clients may hide or badge it.
        /// Added in 0.110.
        #[serde(default)]
        pub temporary: bool,
        /// How a session a person starts here begins; none (the default) follows Settings.
        /// Added in 0.133.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub sessions: Option<EnvironmentSessionDefaults>,
    }
);

wire_copy!(
    /// Whether an environment's new sessions are offered `run_script`: `auto` gives it to a
    /// model that runs on this machine.
    #[serde(rename_all = "snake_case")]
    pub enum EnvironmentCodeMode {
        Off,
        On,
        Auto,
    }
);

wire_default!(
    /// How a session a person starts in an environment begins. The user's own record: only the
    /// user sets it, never an agent, a mod, a paired phone or a project's configuration. A pick
    /// made for one session wins over it; an empty field follows Settings.
    pub struct EnvironmentSessionDefaults {
        /// Chat or code.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub mode: Option<SessionMode>,
        /// The profile, as `session.create` takes it in `harness` (`consul`, `native`, ...).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub profile: Option<String>,
        /// Overrides `harness.code_mode`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub code_mode: Option<EnvironmentCodeMode>,
    }
);

wire_default!(
    /// An environment's plugin lists, by plugin name. `enabled` turns on a plugin the user turned
    /// off for everyone (never one a trusted repository's file disables); `disabled` turns one off
    /// here. A plugin the load-time gate withholds stays withheld.
    pub struct EnvironmentPlugins {
        #[serde(default)]
        pub enabled: Vec<String>,
        #[serde(default)]
        pub disabled: Vec<String>,
        /// Suggested plugins the user dismissed (stage 7).
        #[serde(default)]
        pub dismissed_suggestions: Vec<String>,
        /// Folders whose suggestions are muted (stage 7).
        #[serde(default)]
        pub muted_suggestion_sources: Vec<String>,
    }
);

wire_default!(
    /// Where an environment's tools run. `local` is this machine (under the configured isolation
    /// tier); the others run them inside a Docker container, a WSL distribution, or over SSH, and the
    /// environment's folders are paths there.
    #[serde(tag = "kind", rename_all = "snake_case")]
    pub enum EnvironmentRuntime {
        #[default]
        Local,
        /// With `container`, commands run in that running container (`docker exec`) and folders are
        /// paths inside it. Without, each command runs in a fresh container from `image` with the
        /// environment's (local) folders mounted, as the container isolation tier does.
        Docker {
            image: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            #[ts(optional)]
            container: Option<String>,
        },
        /// A WSL distribution (Windows only); Windows folder paths become `/mnt/<drive>/…`.
        Wsl { distro: String },
        /// A host reached with the system `ssh` client: an alias from the SSH config, or
        /// `user@host[:port]`. Authentication uses the user's keys and agent.
        Ssh { host: String },
    }
);

impl EnvironmentRuntime {
    /// Whether the environment's folders are paths inside the runtime rather than on this
    /// machine.
    pub fn is_remote(&self) -> bool {
        match self {
            EnvironmentRuntime::Local => false,
            EnvironmentRuntime::Docker { container, .. } => container.is_some(),
            EnvironmentRuntime::Wsl { .. } | EnvironmentRuntime::Ssh { .. } => true,
        }
    }
}

#[cfg(test)]
mod redaction_span_tests {
    #[test]
    fn a_span_from_an_older_daemon_has_no_id() {
        let span: super::RedactionSpan = serde_json::from_value(serde_json::json!({
            "place": "event 1", "class": "secret", "strength": "certain",
            "what": "a token", "before": "", "after": "",
        }))
        .unwrap();
        assert!(span.id.is_empty());
    }
}
