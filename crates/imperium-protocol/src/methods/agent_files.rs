//! `agent_files.*`: the user's and a project's custom agent files (Markdown with YAML front
//! matter in `agents/` folders), listed, saved and deleted by the desktop app.
//!
//! Saving and deleting are the user's own calls, as for connectors: an agent file shapes what a
//! subagent is told and may use, so a token holder that is not the user's own process (an agent's
//! command, a mod's page, a paired phone) gets `-32005`. Listing stays open. A project's files
//! are repository content: they are listed and may be edited, but sessions load them only for a
//! folder in `mcp.trusted_projects`.

use super::*;

wire_copy!(
    /// Whose agent files: the user's own folder, or a project's (an environment's first folder).
    #[serde(rename_all = "snake_case")]
    pub enum AgentFileScope {
        User,
        Project,
    }
);

method!(
    /// `agent_files.list`: every agent file in the user's `agents/` folder and, with `environment`,
    /// in the environment's project folder (`.claude/agents` and `.imperium/agents`), including a
    /// file that cannot be used, so it can be fixed.
    pub AgentFilesList("agent_files.list"): AgentFilesListParams => AgentFilesListResult
);

wire_default!(
    pub struct AgentFilesListParams {
        /// The environment whose first folder holds the project's files; the user's only when left
        /// out or when the environment has no local folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment: Option<String>,
    }
);

wire!(
    pub struct AgentFilesListResult {
        pub files: Vec<AgentFileEntry>,
        /// The user's agents folder (it may not exist yet).
        pub user_dir: String,
        /// The project folder the project files were read from; `null` without an environment or a
        /// local folder.
        pub project_dir: Option<String>,
        /// Whether the project folder is in the user's `mcp.trusted_projects`, so sessions load its
        /// agent files. Untrusted files are listed but never loaded.
        pub project_trusted: bool,
        /// Problems that kept a folder from being read (a symbolic link, say).
        pub problems: Vec<String>,
    }
);

wire!(
    /// One agent file as it is on disk.
    pub struct AgentFileEntry {
        pub scope: AgentFileScope,
        /// The folder it is in: `agents` for the user's, `.claude/agents` or `.imperium/agents`
        /// for a project's.
        pub folder: String,
        /// The path below that folder, with `/`.
        pub file: String,
        /// The full path.
        pub path: String,
        /// The whole file.
        pub text: String,
        /// The front matter's name; `null` when the file cannot be read as an agent.
        pub name: Option<String>,
        pub description: Option<String>,
        /// The tools it lists, as written; `null` when it takes the parent's.
        pub tools: Option<Vec<String>>,
        pub model: Option<String>,
        /// Why the file is not a usable agent, one line; `null` when it is.
        pub problem: Option<String>,
        /// Keys in the front matter that are ignored.
        pub ignored_keys: Vec<String>,
        /// Whether sessions load it: always for the user's, for a project's only when trusted.
        pub loaded: bool,
        /// Whether `agent_files.save` and `agent_files.delete` accept its name. A file whose name
        /// they refuse (a Windows device name, say) is shown but cannot be changed from the app.
        pub editable: bool,
    }
);

wire!(
    /// Names a file for `agent_files.save` and `agent_files.delete`.
    pub struct AgentFileRef {
        pub scope: AgentFileScope,
        /// A project's folder: `.claude/agents` or `.imperium/agents`. Ignored for the user's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub folder: Option<String>,
        /// The path below the folder, with `/`: up to three parts of letters, digits, `.`, `_` and
        /// `-`, ending in `.md`.
        pub file: String,
        /// The environment of a project's file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment: Option<String>,
    }
);

method!(
    /// `agent_files.save`: writes the file after checking it as a session would read it. Nothing is
    /// written when `problems` is not empty.
    pub AgentFilesSave("agent_files.save"): AgentFilesSaveParams => AgentFilesSaveResult
);

wire!(
    pub struct AgentFilesSaveParams {
        pub target: AgentFileRef,
        /// The whole file: front matter, then the instructions.
        pub text: String,
        /// A new file: refused when one is already there. Otherwise the file must exist.
        #[serde(default)]
        pub create: bool,
    }
);

wire!(
    pub struct AgentFilesSaveResult {
        /// Whether the file was written.
        pub saved: bool,
        /// What is wrong with it, one line each; empty when saved.
        pub problems: Vec<String>,
        /// The file as written, when saved.
        pub file: Option<AgentFileEntry>,
    }
);

method!(
    /// `agent_files.delete`: removes one agent file. A project's file is removed from the working
    /// tree only.
    pub AgentFilesDelete("agent_files.delete"): AgentFileRef => AgentFilesDeleteResult
);

wire!(
    pub struct AgentFilesDeleteResult {
        /// `false` when there was no such file.
        pub removed: bool,
    }
);
