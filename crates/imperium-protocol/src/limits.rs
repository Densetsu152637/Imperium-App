//! Resource caps: the `resource.limited` notification, sent when a cap stops (or refuses to
//! start, or warns about) a process Imperium started.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Notification: a unit reached a cap, was refused one, or crossed it in `warn` mode; params are
/// [`ResourceLimited`].
pub const RESOURCE_LIMITED: &str = "resource.limited";

wire_copy!(
    /// What happened to the unit.
    #[serde(rename_all = "snake_case")]
    pub enum ResourceAction {
        /// The cap stopped the unit and everything it started.
        Stopped,
        /// The unit was not started: it would not have fit its cap or its session's.
        RefusedStart,
        /// The unit reached 80% of its cap and still runs.
        NearLimit,
        /// `limits.mode = "warn"`: the unit crossed its cap and nothing was enforced.
        Warned,
    }
);

wire!(
    /// A cap that acted on a process (`resource.limited`).
    pub struct ResourceLimited {
        pub session_id: Option<String>,
        pub agent_id: Option<String>,
        /// The kind of process: `command`, and later `mcp`, `hook`, `browser`, `internal`, `model`.
        pub class: String,
        /// What ran, cut to 200 characters and cleaned (it comes from outside).
        pub unit: String,
        /// `memory`, `processes`, `tasks`, `cpu`, `session_memory`, `session_processes`,
        /// `total_memory`, `total_processes` or `unmeasured`.
        pub limit: String,
        /// The cap's value: bytes for the memory limits, a count for the others.
        #[ts(type = "number")]
        pub value: u64,
        /// The unit's peak of the same measure.
        #[ts(type = "number")]
        pub peak: u64,
        pub action: ResourceAction,
        /// The setting that raises it (only the user can).
        pub setting: String,
        /// A sentence for the user, as the agent was told.
        pub message: String,
    }
);
