use std::path::{Path, PathBuf};

use imperium_config::{Paths, Settings};
use imperium_engine::KEYS_DIR;

use super::DaemonState;

/// The team layer's local file (accepted allows, ignored rules), in `<config>`.
pub(crate) const TEAM_FILE: &str = "team.toml";

/// Signers trusted when `require_signed` is on, in `<config>`.
pub(crate) const SIGNERS_FILE: &str = "signers";

/// The team repository checkout, in `<data>`.
pub(crate) const TEAM_CHECKOUT_DIR: &str = "team";

/// Sharing proposals (`proposals.json`), in `<data>`.
pub(crate) const SYNC_DIR: &str = "sync";

/// Bundle signing pins, in `<data>`.
pub(crate) const SIGNING_PINS_FILE: &str = "signing-pins.json";

/// Persistent agents' state, inbox and activity, in `<data>`.
pub(crate) const AGENTS_DIR: &str = "agents";

/// Persistent agents' notes, inside [`AGENTS_DIR`] so its guard covers them.
#[allow(dead_code)]
pub(crate) const AGENT_NOTES_DIR: &str = "agents/notes";

/// The voice consent record, in `<data>`.
pub(crate) const VOICE_CONSENT_FILE: &str = "voice-consent.json";

/// Workflow run journals (caps, args, approval state), in `<data>`.
pub(crate) const WORKFLOW_RUNS_DIR: &str = "workflow-runs";

/// Harness candidates, evidence and promotions, in `<data>`.
pub(crate) const HARNESS_CANDIDATES_DIR: &str = "harness-candidates";

/// The harness candidates of an environment (or of the sessions in none).
pub(crate) fn candidates_dir(paths: &Paths, environment_id: Option<&str>) -> PathBuf {
    let name = match environment_id {
        Some(id)
            if id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) =>
        {
            id
        }
        _ => "no-environment",
    };
    paths.data_dir().join(HARNESS_CANDIDATES_DIR).join(name)
}

impl DaemonState {
    /// A deleted environment takes its harness candidates with it; promoted versions live in
    /// the user's own configuration.
    pub(crate) fn forget_candidates(&self, environment_id: &str) {
        let _ = std::fs::remove_dir_all(candidates_dir(&self.paths, Some(environment_id)));
    }
}

/// The user's answers about language servers, in `<data>` (`lang::guard` reads and writes it).
pub(crate) const LANG_APPROVALS_FILE: &str = "lsp-approvals.json";

/// Project folder trust, permission-rule trust, hook and language-program approvals and
/// browser site grants, in `<data>`: each is an approval the daemon reads back.
pub(crate) const APPROVAL_FILES: [&str; 5] = [
    "project-trust.json",
    "permission-trust.json",
    "hook-approvals.json",
    LANG_APPROVALS_FILE,
    "browser-sites.json",
];

/// Hand-over records, in `<data>`.
pub(crate) const HANDOVER_DIR: &str = "handover";

/// The user's own stores that no file tool writes and no command names unasked.
fn guarded_stores(paths: &Paths) -> Vec<PathBuf> {
    let config = [TEAM_FILE, imperium_config::TEAM_PREVIOUS_FILE, SIGNERS_FILE]
        .map(|name| paths.config_dir().join(name));
    let data = [
        TEAM_CHECKOUT_DIR,
        SYNC_DIR,
        SIGNING_PINS_FILE,
        AGENTS_DIR,
        VOICE_CONSENT_FILE,
        WORKFLOW_RUNS_DIR,
        HARNESS_CANDIDATES_DIR,
        HANDOVER_DIR,
    ]
    .into_iter()
    .chain(APPROVAL_FILES)
    .map(|name| paths.data_dir().join(name));
    config.into_iter().chain(data).collect()
}

/// Asks the safety floor to guard the folders whose files the daemon runs or vouches for: the
/// installed mods (an approval vouches for their files), the plugin folders (the user's own
/// can carry hooks that rewrite calls) and the user's Ratio harnesses, the pinned policy packs in `<data>/packs`,
/// `<data>/runtimes`, `<config>/plugins`, the marketplace clones in `<data>/marketplaces` and `extensions.plugin_dirs`
/// of the user's settings. A writer agent that can reach one of those folders could otherwise plant a
/// plugin, so a write there is always asked about.
pub(super) fn protect_extension_dirs(paths: &Paths, settings: &Settings) {
    use imperium_policy::permissions::{protect_dir, refuse_writes_under};
    // What the daemon loads as the user's own and runs or follows is never written by a file
    // tool: `write_file` and `edit_file` refuse (they do not ask) in every mode, whatever a rule
    // or an answer says. Only these paths, not the whole config folder: on macOS the config,
    // data and cache folders are one folder, which also holds the workspaces and worktrees.
    // `harnesses` holds the user's Ratio packages, which run with the user's trust.
    for folder in [
        "skills",
        "agents",
        "commands",
        "mods",
        "plugins",
        "harnesses",
        crate::eval::promote::VERSIONS_DIR,
    ] {
        refuse_writes_under(&paths.config_dir().join(folder));
    }
    refuse_writes_under(&paths.user_config_file());
    for store in guarded_stores(paths) {
        refuse_writes_under(&store);
        imperium_policy::permissions::guard_commands_naming(&store);
    }
    // `models.toml` is a full settings layer (hooks, MCP servers, plugin folders), `connectors.json`
    // can replace a catalogue connector's command, and personalities are instructions.
    refuse_writes_under(&paths.app_models_file());
    // A shell redirect (`echo ... >> <config>/config.toml`) is no file tool: a command line that
    // names either settings file asks every time. The files, not the folder, which on macOS also
    // holds the workspaces.
    imperium_policy::permissions::guard_commands_naming(&paths.user_config_file());
    imperium_policy::permissions::guard_commands_naming(&paths.app_models_file());
    refuse_writes_under(&paths.config_dir().join("connectors.json"));
    refuse_writes_under(&paths.config_dir().join("personalities"));
    // The daemon's approval records are unsigned: a write would be an approval.
    for store in [
        "skill-installs.json",
        "plugin-installs.json",
        "mod-approvals.json",
    ] {
        refuse_writes_under(&paths.data_dir().join(store));
    }
    // The rest of the daemon's own state, which it reads back as trusted: paired devices,
    // environments (folders, permissions, agents), the initiative and schedules (they start work
    // unasked) and the journal of changes agents made.
    for state in [
        "devices.json",
        "environments.json",
        "initiative.json",
        "agent-starts.json",
        "schedules",
        "config-changes.json",
    ] {
        refuse_writes_under(&paths.data_dir().join(state));
    }
    // The paired computers and their rights: a write would be a pairing.
    #[cfg(feature = "pool")]
    refuse_writes_under(&paths.data_dir().join("pool"));
    // Whether remote access is on, and which phones the relay must turn away.
    refuse_writes_under(&paths.data_dir().join("remote"));
    // The signed-in browser profile (its cookies): no file tool reads or writes it, and a command
    // that names it asks every time.
    imperium_policy::permissions::refuse_access_under(&paths.browser_profile_dir());
    // The bearer tokens of `mcp-serve --http`: whoever reads one may open a session.
    imperium_policy::permissions::refuse_access_under(&paths.mcp_http_dir());
    // The history of memory (MG/5): it keeps what was forgotten, and a rewritten one could be
    // restored as the user's own text.
    imperium_policy::permissions::refuse_access_under(
        &paths.data_dir().join("memory").join("history"),
    );
    // The scope stores (tool results moved out of a conversation) and the key their files are
    // signed with: an agent that read one would pass by the labels recall checks, and one that
    // wrote one could make text of its own look trusted. A pattern, so the store of a session
    // created later is covered.
    imperium_policy::permissions::refuse_access_with(
        &paths.data_dir().join("sessions").join("*.scopes"),
        imperium_policy::permissions::SCOPE_STORE_ADVICE,
    );
    // A branch's waiting memory changes (MG/6): they become the user's memory when it is merged.
    imperium_policy::permissions::refuse_access_under(
        &paths.data_dir().join("sessions").join("*.memory"),
    );
    // The harnesses a session's model wrote: the daemon checked each version as it was stored, and
    // reads it back as that version.
    imperium_policy::permissions::refuse_access_with(
        &paths.data_dir().join("sessions").join("*.harnesses"),
        imperium_policy::permissions::AUTHORED_HARNESS_ADVICE,
    );
    imperium_policy::permissions::refuse_access_with(
        &paths.data_dir().join(KEYS_DIR),
        imperium_policy::permissions::DAEMON_KEYS_ADVICE,
    );
    protect_dir(&paths.config_dir().join("mods"));
    protect_dir(&paths.config_dir().join("plugins"));
    protect_dir(&paths.config_dir().join("harnesses"));
    // A command that names the harness folder asks too (`cp x <config>/harnesses/...`), as for
    // the runtimes below: the packages there run with the user's trust.
    imperium_policy::permissions::guard_commands_naming(&paths.config_dir().join("harnesses"));
    // Promoted harness versions: applied only when they match the daemon's record.
    let versions = paths.config_dir().join(crate::eval::promote::VERSIONS_DIR);
    protect_dir(&versions);
    imperium_policy::permissions::guard_commands_naming(&versions);
    // Pinned policy packs: agents read their files as instructions, so a write is always asked.
    protect_dir(&paths.data_dir().join("packs"));
    // Imperium Cloud's account record, local caps and catalogue: a write, or a command naming
    // the folder, asks every time, and only the user may answer.
    imperium_policy::permissions::protect_dir_for_user(&crate::cloud::cloud_dir(paths));
    // The marketplaces' clones: a plugin installed from one is copied out of its folder.
    protect_dir(&paths.data_dir().join("marketplaces"));
    // The installed runtimes (`llama-server` and the managed vLLM environment): a write there
    // would swap a binary the daemon launches after it was verified at install, so it is
    // refused, not asked about.
    imperium_policy::permissions::refuse_writes_under(&paths.data_dir().join("runtimes"));
    // A command that names the folder asks too (`cp x <data>/runtimes/...`).
    imperium_policy::permissions::guard_commands_naming(&paths.data_dir().join("runtimes"));
    // A build `runtime.update` installed beside the user's own llama.cpp folders, which
    // `custom_path` then names: guarded the same way.
    if let Some(server) = &settings.runtime.llamacpp.custom_path {
        crate::llama_runtime::guard_beside_build(server);
    }
    // Plugins in the user's own folders skip the load-time gate, so neither a file tool nor a
    // sandboxed command writes there.
    for dir in &settings.extensions.plugin_dirs {
        guard_plugin_dir(dir);
    }
}

/// Guards a plugin folder whose hooks and servers the daemon loads and runs unconfined: a write
/// there asks or is refused for the file tools, and commands in the OS and container tiers get it
/// read-only, even where a session folder or a writable grant contains it. The folder is made if
/// it is missing (a missing folder cannot be mounted read-only); one that cannot be made is
/// logged and left unguarded, so it does not refuse every command daemon-wide.
pub(super) fn guard_plugin_dir(dir: &Path) {
    imperium_policy::permissions::protect_dir(dir);
    imperium_policy::permissions::refuse_writes_under(dir);
    // A relative folder is read against the daemon's own folder, as the loader reads it.
    match std::path::absolute(dir) {
        Ok(absolute) => {
            for unmade in imperium_tools::guard_from_commands_if_made([absolute]) {
                tracing::warn!(
                    folder = %unmade.display(),
                    "the plugin folder does not exist and cannot be made; it is not guarded"
                );
            }
        }
        Err(error) => {
            tracing::warn!(folder = %dir.display(), %error, "could not guard the plugin folder")
        }
    }
}

/// What the daemon keeps for itself that no command may read: the sessions' transcripts with the
/// index built from them, the users' attachments, the session bundles and the daemon's logs, then the keys it signs
/// its own files with, the TLS listeners' folders (their private keys) and the daemon's own log
/// file.
pub(super) fn daemon_private_paths(paths: &Paths) -> Vec<PathBuf> {
    let mut private = transcript_paths(paths);
    private.push(paths.data_dir().join("memory").join("history"));
    private.extend(
        [KEYS_DIR, "tls", "phone-tls", "imperium-core.log"].map(|name| paths.data_dir().join(name)),
    );
    private
}

/// The hidden folders that hold a folder per session, which that session is granted: the
/// attachments, and the transcripts, beside which its saved tool results are kept.
pub(super) fn session_owned_parents(paths: &Paths) -> [PathBuf; 2] {
    ["attachments", "sessions"].map(|name| paths.data_dir().join(name))
}

fn transcript_paths(paths: &Paths) -> Vec<PathBuf> {
    ["sessions", "index", "attachments", "exports", "logs"]
        .map(|name| paths.data_dir().join(name))
        .into()
}

fn protect_gpu_recovery(paths: &Paths, hidden: &mut Vec<PathBuf>) {
    use imperium_local::supervisor::{GPU_RECOVERY_DIR, prepare_gpu_recovery_dir};
    let path = paths.data_dir().join(GPU_RECOVERY_DIR);
    imperium_policy::permissions::refuse_access_with(
        &path,
        "this folder holds the daemon's GPU recovery journal; only the service operator can edit it",
    );
    let dir = prepare_gpu_recovery_dir(paths.data_dir()).unwrap_or_else(|error| {
        // The local model runtime warns when it falls back to pauses kept in memory.
        tracing::debug!(%error, "could not prepare the GPU recovery directory");
        path
    });
    // Even an unusable existing journal must remain hidden until an operator repairs it.
    imperium_tools::require_present([dir.clone()]);
    hidden.push(dir);
}

/// Keeps what would hand a command the daemon out of the OS isolation tier: the endpoint file
/// (it holds the access token), the local socket's folder, the paired phones' file, the
/// encrypted secret store with its key or passphrase file, the signed-in browser profile, the TLS
/// private keys and the session transcripts. A command that read the token, or
/// opened the socket, could change the configuration or start an unconfined session, which
/// would run code outside the sandbox.
pub(super) fn hide_credentials_from_os_tier(paths: &Paths, settings: &Settings) {
    let mut hidden = paths.daemon_credential_paths();
    if let Some(file) =
        std::env::var_os(imperium_config::PASSPHRASE_FILE_ENV).filter(|file| !file.is_empty())
    {
        hidden.push(file.into());
    }
    // A socket folder the operator chose (`daemon.socket_dir`) holds the socket and `endpoint.json`
    // (with the token) just as `<data>/ipc` does.
    if let Some(folder) = &settings.daemon.socket_dir {
        hidden.push(folder.clone());
    }
    // Only a path that exists when a command starts is hidden from it. The transcripts' folders
    // the keys' and the HTTP MCP tokens' are made now, so one written while a command runs is not readable; the TLS
    // folders appear when their listener starts with the daemon (their absence says that no
    // listener has a key).
    for folder in transcript_paths(paths)
        .into_iter()
        .chain([paths.data_dir().join(KEYS_DIR), paths.mcp_http_dir()])
    {
        if let Err(error) = std::fs::create_dir_all(&folder) {
            tracing::warn!(folder = %folder.display(), %error, "could not create the folder");
        }
    }
    protect_gpu_recovery(paths, &mut hidden);
    hidden.extend(daemon_private_paths(paths));
    imperium_tools::hide_from_os_sandbox(hidden);
    // A session is granted its own attachments and saved tool results, which its commands read
    // too; every other session's stay hidden.
    imperium_tools::reopen_read_grants_under(session_owned_parents(paths));
    // The endpoint file exists while the daemon runs: while it is missing (a folder around it was
    // renamed away), no command runs in the OS or container tier.
    imperium_tools::require_present([paths.daemon_endpoint_file()]);
    // The folders are made now, not on first use: nothing else creates the configuration folder,
    // and a folder that is missing cannot be guarded, so a command could create it and write a
    // `config.toml` of hooks or MCP servers that the daemon would then run unconfined.
    for folder in [paths.config_dir(), paths.data_dir()] {
        if let Err(error) = std::fs::create_dir_all(folder) {
            tracing::warn!(folder = %folder.display(), %error, "could not create the folder");
        }
    }
    // The browser profile is made now too, not when the browser first starts: only a path that
    // exists when a command starts is hidden from it, and a command still running when the
    // browser starts must not find the profile readable.
    let profile = paths.browser_profile_dir();
    if let Err(error) = std::fs::create_dir_all(&profile) {
        tracing::warn!(folder = %profile.display(), %error, "could not create the folder");
    }
    // No command in the OS or container tier may write the configuration or data folders (a
    // hook or MCP server added to `config.toml` would run unconfined), even when a session
    // folder or grant contains them; the default workspace, inside `<data>`, stays writable.
    imperium_tools::guard_from_commands([
        paths.config_dir().to_path_buf(),
        paths.data_dir().to_path_buf(),
    ]);
    // Only where agents work stays writable inside them: the workspaces root (the default
    // sessions workspace and each session's scratch folder) and the auto-fix worktrees. Anything
    // else in `<data>` (sessions, schedules, packs, approvals) and all of `<config>` stays
    // read-only, even for a grant there.
    imperium_tools::leave_writable_in_guards([
        settings.workspaces.root(paths),
        paths.data_dir().join("worktrees"),
        // A confined language server builds into its cache.
        paths.data_dir().join("lsp-cache"),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guarded_stores_refuse_writes() {
        let root = tempfile::tempdir().expect("a folder");
        let paths = Paths::under(root.path());
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .expect("the default settings");
        protect_extension_dirs(&paths, &settings);
        assert!(imperium_policy::permissions::refused_write(
            &paths
                .data_dir()
                .join(crate::lang::APPROVALS_FILE)
                .to_string_lossy()
        ));
        let note = paths.data_dir().join(AGENT_NOTES_DIR).join("a1.json");
        assert!(imperium_policy::permissions::refused_write(
            &note.to_string_lossy()
        ));
        for team in [
            paths.config_dir().join(TEAM_FILE),
            paths.data_dir().join(TEAM_CHECKOUT_DIR),
        ] {
            assert!(guarded_stores(&paths).contains(&team), "{}", team.display());
        }
        let lang = paths.data_dir().join("lsp-approvals.json");
        assert!(imperium_policy::permissions::refused_write(
            &lang.to_string_lossy()
        ));
        let starts = paths.data_dir().join("agent-starts.json");
        assert!(imperium_policy::permissions::refused_write(
            &starts.to_string_lossy()
        ));
        for store in guarded_stores(&paths) {
            let inside = store.join("x").to_string_lossy().into_owned();
            assert!(
                imperium_policy::permissions::refused_write(&inside),
                "{inside}"
            );
        }
    }
}
