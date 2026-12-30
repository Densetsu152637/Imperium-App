use super::*;

method!(
    /// `environments.list`: every environment, in the order they were created.
    pub EnvironmentList("environments.list"): EnvironmentListParams => EnvironmentListResult
);

wire_default!(
    pub struct EnvironmentListParams {}
);

wire!(
    pub struct EnvironmentListResult {
        pub environments: Vec<EnvironmentInfo>,
        /// Ids of the local environments with a folder inside a git repository: those a session can
        /// start on worktrees (`session.create` `worktree`).
        #[serde(default)]
        pub git: Vec<String>,
    }
);

method!(
    /// `environments.create`: a new environment, optionally with its first folders.
    pub EnvironmentCreate("environments.create"): EnvironmentCreateParams => EnvironmentInfo
);

wire_default!(
    pub struct EnvironmentCreateParams {
        pub name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub color: Option<String>,
        /// Existing folders to start with (may be empty); paths inside the runtime when it is
        /// remote.
        #[serde(default)]
        pub folders: Vec<String>,
        /// Where tools run; `local` when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub runtime: Option<EnvironmentRuntime>,
        /// Deprecated (since protocol 0.22, removed in a later version): `true` adds one agent named
        /// "Persistent agent". Use `environments.agent_create`. Nothing is created when left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub persistent_agent: Option<bool>,
        /// The environment's default pet, an installed pet's id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub pet: Option<String>,
        /// Path grants and permission rules.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub permissions: Option<crate::permissions::PermissionSet>,
        /// Whether sessions get the project's git worktrees (on when left out).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub project_worktrees: Option<bool>,
        /// An override of where this environment's sessions put their git worktrees, as
        /// `<folder>/<repo>/<branch>` (an absolute path on this machine; no `worktrees.custom_path`
        /// templates). Left out or empty: the global `worktrees.*` (Settings → Worktrees) applies.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub worktree_dir: Option<String>,
        /// Makes a temporary environment (`EnvironmentInfo.temporary`), deleted by the daemon when
        /// its last session ends. Added in 0.110.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub temporary: Option<bool>,
        /// How sessions started here begin. The user's own call. Added in 0.133.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub sessions: Option<EnvironmentSessionDefaults>,
    }
);

method!(
    /// `environments.update`: rename an environment, change its icon, its runtime, or turn its
    /// persistent agent on or off. Fields left out keep their value; an empty `icon`, `color` or
    /// `pet` clears it.
    pub EnvironmentUpdate("environments.update"): EnvironmentUpdateParams => EnvironmentInfo
);

wire_default!(
    pub struct EnvironmentUpdateParams {
        pub id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub icon: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub color: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub pinned: Option<bool>,
        /// A new runtime. Folders are kept as they are (Windows paths are translated for WSL).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub runtime: Option<EnvironmentRuntime>,
        /// Deprecated (since protocol 0.22, removed in a later version): `true` adds an agent named
        /// "Persistent agent" when the environment has none; `false` deletes all its agents. Use
        /// `environments.agent_create` and `environments.agent_delete`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub persistent_agent: Option<bool>,
        /// The default pet; an empty id clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub pet: Option<String>,
        /// Replaces the path grants and permission rules. Rules apply to running sessions from
        /// their next call; grants to sessions started afterwards.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub permissions: Option<crate::permissions::PermissionSet>,
        /// Turns the project's git worktrees on or off for sessions started afterwards.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub project_worktrees: Option<bool>,
        /// Sets the folder this environment's sessions put their git worktrees in, for sessions
        /// started afterwards (an override of the global `worktrees.*`); an empty path clears it,
        /// so `worktrees.*` (Settings → Worktrees) applies again.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub worktree_dir: Option<String>,
        /// `false` keeps a temporary environment for good (`EnvironmentInfo.temporary`); `true` is
        /// refused, so no environment of the user's can be made deletable. Added in 0.110.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub temporary: Option<bool>,
        /// Replaces the whole record of how sessions started here begin: an empty field follows
        /// Settings, and leaving `sessions` out changes nothing. Sessions already started keep
        /// what they recorded. The user's own call. Added in 0.133.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub sessions: Option<EnvironmentSessionDefaults>,
    }
);

method!(
    /// `environments.test_runtime`: checks that an environment's runtime can be reached: Docker is
    /// running and has the image (or the container is running), the WSL distribution exists, or
    /// SSH connects without asking for anything.
    pub EnvironmentTestRuntime("environments.test_runtime"): EnvironmentRef => RuntimeTestResult
);

wire!(
    pub struct RuntimeTestResult {
        pub ok: bool,
        /// What was found, or what to fix, in a sentence.
        pub message: String,
    }
);

method!(
    /// `environments.delete`: forget an environment. Its folders and running sessions are left
    /// alone.
    pub EnvironmentDelete("environments.delete"): EnvironmentDeleteParams => Accepted
);

wire_default!(
    /// Names one environment.
    pub struct EnvironmentRef {
        pub id: String,
    }
);

method!(
    /// `environments.config`: what the environment's own `.imperium/config.toml` (and
    /// `config.local.toml`) in its first folder changes for the sessions started there, and what was
    /// refused. The files can only narrow the user's settings.
    pub EnvironmentConfigGet("environments.config"): EnvironmentRef => EnvironmentConfigResult
);

wire!(
    pub struct EnvironmentConfigResult {
        /// The folder whose `.imperium` folder holds the files: the environment's first folder.
        /// None when it has no folder on this machine.
        pub folder: Option<String>,
        /// The files that were read.
        pub files: Vec<String>,
        /// Whether the folder is in the user's `mcp.trusted_projects`, so the servers and plugins
        /// the files name may start.
        pub trusted: bool,
        /// What the files changed, one line each.
        pub applied: Vec<String>,
        /// What was ignored or refused, and why, one line each.
        pub refused: Vec<String>,
    }
);

method!(
    /// `environments.add_folder`: add an existing folder to an environment. Sessions started from
    /// then on may use it.
    pub EnvironmentAddFolder("environments.add_folder"): EnvironmentFolderParams => EnvironmentInfo
);

method!(
    /// `environments.remove_folder`: remove a folder from an environment.
    pub EnvironmentRemoveFolder("environments.remove_folder"): EnvironmentFolderParams => EnvironmentInfo
);

wire_default!(
    pub struct EnvironmentFolderParams {
        pub id: String,
        /// An absolute folder path.
        pub folder: String,
    }
);

/// Notification sent to every client when environments change; the payload is an
/// [`EnvironmentListResult`].
pub const ENVIRONMENTS_CHANGED: &str = "environments.changed";

wire!(
    pub struct SessionSendParams {
        pub session_id: String,
        pub text: String,
        /// `queue` (the default) or `steer`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub mode: Option<crate::session::SendMode>,
        /// A running subagent's task id (`t1`, ...); the root agent when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub agent_id: Option<String>,
        /// Go ahead although a budget in the session's scope is used up and says to ask first.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub confirm_budget: Option<bool>,
        /// Files staged with `session.attach`. The daemon checks each again (it must still be in
        /// the session's attachments folder or inside its folders and grants) and sets `vision`
        /// from the session's model. A message with attachments may have empty text.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[ts(as = "Option<Vec<crate::session::Attachment>>", optional)]
        pub attachments: Vec<crate::session::Attachment>,
        /// A person typed this text in one of their own clients (the chat, the desktop composer and
        /// a headless run's task set it; a paired phone client may set it when a person typed the
        /// text). Only such a message to the root agent has a
        /// leading `/<skill>` or `/<command>` expanded; without it (the default) the text reaches
        /// the model as written, as for a message another agent or tool wrote.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        pub typed: bool,
    }
);

wire_default!(
    pub struct EnvironmentDeleteParams {
        pub id: String,
        /// The `digest` of the preview shown; refused when the state has changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub preview: Option<String>,
        /// Owned paths to detach and leave on disk.
        #[serde(default)]
        pub keep: Vec<String>,
        /// Owned paths to remove although they hold work.
        #[serde(default)]
        pub force: Vec<String>,
    }
);

method!(
    /// `environments.delete_preview`: the user's own call: what deleting an environment would remove and keep.
    pub EnvironmentDeletePreview("environments.delete_preview"): EnvironmentRef => EnvironmentDeletePreviewResult
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum OwnedItemKind {
        #[default]
        Worktree,
        Branch,
        TempFolder,
    }
);

wire_copy!(
    #[derive(Default)]
    #[serde(rename_all = "snake_case")]
    pub enum OwnedItemFate {
        Removed,
        #[default]
        Kept,
    }
);

wire_default!(
    pub struct OwnedItem {
        /// The folder, or the branch name.
        pub path: String,
        pub kind: OwnedItemKind,
        pub fate: OwnedItemFate,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub reason: Option<String>,
        /// Ignored files in it will be deleted.
        #[serde(default)]
        pub ignored_files: bool,
    }
);

wire_default!(
    pub struct EnvironmentDeletePreviewResult {
        #[serde(default)]
        pub items: Vec<OwnedItem>,
        pub digest: String,
    }
);
