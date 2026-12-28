use super::*;

method!(
    /// `environments.request_folder`: ask to add an existing folder to an environment on behalf of a
    /// caller that may not widen access itself (the MCP server). The daemon never adds the folder
    /// silently: a deny rule or the safety floor refuses it, a configured `environment_add_folder`
    /// allow rule applies it, and anything else waits in `approvals.list` for the user's answer.
    pub EnvironmentRequestFolder("environments.request_folder"): EnvironmentFolderRequest => EnvironmentAccessResult
);

wire_default!(
    pub struct EnvironmentFolderRequest {
        /// The environment's id.
        pub id: String,
        /// An absolute folder on the daemon's machine.
        pub folder: String,
        /// Seconds to wait for the user's answer before replying `pending`; the request stays
        /// queued and is applied when approved. Zero (the default) replies at once.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub wait_s: Option<u64>,
    }
);

method!(
    /// `environments.request_memory`: ask to write an entry into an environment's `Memory.md`, which
    /// every later session in the environment reads. The entry is checked as `memory_remember`
    /// checks it; then `memory.write.environment` decides: `off` refuses, `auto` writes, `ask`
    /// queues an approval that shows the whole entry.
    pub EnvironmentRequestMemory("environments.request_memory"): EnvironmentMemoryRequest => EnvironmentAccessResult
);

wire_default!(
    pub struct EnvironmentMemoryRequest {
        /// The environment's id.
        pub id: String,
        /// The entry's name: kebab-case, at most 64 characters. An entry of the same name is
        /// replaced.
        pub name: String,
        /// One line saying what the entry is.
        pub description: String,
        /// The entry's type (`user`, `feedback`, `project`, `reference` or `lesson`).
        pub kind: String,
        /// The entry's text.
        pub body: String,
        /// Seconds to wait for the user's answer before replying `pending` (zero replies at once).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub wait_s: Option<u64>,
    }
);

wire_copy!(
    /// What became of a request to widen an environment.
    #[serde(rename_all = "snake_case")]
    pub enum AccessStatus {
        /// The change was made.
        Applied,
        /// The environment already had it.
        Unchanged,
        /// Waiting for the user's approval (`approval_id`); it applies when approved.
        Pending,
        /// A rule or the user said no; nothing changed.
        Denied,
    }
);

wire!(
    pub struct EnvironmentAccessResult {
        pub status: AccessStatus,
        /// What happened, or what the caller is waiting for, in a sentence.
        pub detail: String,
        /// The request in `approvals.list`, while `pending`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub approval_id: Option<u64>,
        /// The environment as it is now.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pub environment: Option<EnvironmentInfo>,
    }
);
