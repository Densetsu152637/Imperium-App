use super::*;

/// `memory.consolidate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryConsolidate {
    #[default]
    Off,
    /// The documented cadence, and what the older `on` means.
    #[serde(alias = "on")]
    Weekly,
    Monthly,
}

/// `memory.branch_writes`: where a branched session's memory writes go.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryBranchWrites {
    /// Kept aside until the branch's changes are applied.
    #[default]
    Overlay,
    /// Straight into the shared memory.
    Shared,
}

/// Global memory and environments' `Memory.md` (see docs/17-memory.md).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct MemorySettings {
    pub enabled: bool,
    /// Whether agents may save memories in each scope: `auto`, `ask`, or `off`.
    pub write: MemoryWrite,
    /// Add the best-matching memories to each message before the root agent sees it.
    pub recall: bool,
    pub max_index_tokens: usize,
    pub max_recall_tokens: usize,
    /// Consolidate memories in the background (model calls).
    pub consolidate: MemoryConsolidate,
    pub branch_writes: MemoryBranchWrites,
    /// Index session journals in the background for `session.search` and offer agents the
    /// `search_sessions` tool.
    pub session_search: bool,
    /// Which sessions an agent's `search_sessions` reaches: its own environment, or every
    /// environment.
    pub session_search_scope: SessionSearchScope,
    /// A model table id (or `<endpoint>:<model>`) of an embedding model on an OpenAI-compatible
    /// endpoint; empty means keyword search only.
    pub embedding_model: String,
    /// Which memories may be sent to a hosted service.
    pub cloud: MemoryCloud,
    /// Rank `imperium memory search` with a SQLite cache under `<data>/memory/index`. Off until
    /// the retrieval evaluation shows it is no worse than the term scorer.
    pub search_cache: bool,
}

impl Default for MemorySettings {
    fn default() -> Self {
        MemorySettings {
            enabled: true,
            write: MemoryWrite::default(),
            recall: true,
            max_index_tokens: 1500,
            max_recall_tokens: 1500,
            consolidate: MemoryConsolidate::Off,
            branch_writes: MemoryBranchWrites::Overlay,
            session_search: true,
            session_search_scope: SessionSearchScope::Environment,
            embedding_model: String::new(),
            cloud: MemoryCloud::Allow,
            search_cache: false,
        }
    }
}

/// Which sessions an agent's `search_sessions` tool reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionSearchScope {
    /// Sessions in the agent's own environment (or, outside any environment, its folder).
    Environment,
    /// Sessions in every environment.
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct MemoryWrite {
    pub global: WritePolicy,
    /// An environment's `Memory.md`, which also holds what used to be the project's private
    /// and shared memory (see docs/17-memory.md#environment-memory-implemented). The older
    /// `project` and `project_private` keys are ignored.
    pub environment: WritePolicy,
}

impl Default for MemoryWrite {
    fn default() -> Self {
        MemoryWrite {
            global: WritePolicy::Ask,
            environment: WritePolicy::Ask,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WritePolicy {
    Auto,
    Ask,
    Off,
}

/// Which memories may be sent to a hosted service (see docs/17-memory.md). The guard that reads
/// it is `may_send_off_machine` in `imperium-memory`, which takes [`MemoryCloud::as_str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MemoryCloud {
    /// All but the entries marked `share: local-only`.
    Allow,
    /// Names and descriptions, not bodies.
    IndexOnly,
    /// None.
    Deny,
}

impl MemoryCloud {
    /// The value as the settings file spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryCloud::Allow => "allow",
            MemoryCloud::IndexOnly => "index-only",
            MemoryCloud::Deny => "deny",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consolidation_cadence_and_branch_writes_are_read() {
        let read = |text: &str| toml::from_str::<MemorySettings>(text).unwrap();
        for (text, cadence) in [
            ("off", MemoryConsolidate::Off),
            ("on", MemoryConsolidate::Weekly),
            ("weekly", MemoryConsolidate::Weekly),
            ("monthly", MemoryConsolidate::Monthly),
        ] {
            let text = format!("consolidate = \"{text}\"");
            assert_eq!(read(&text).consolidate, cadence, "{text}");
        }
        assert_eq!(read("").branch_writes, MemoryBranchWrites::Overlay);
        let shared = read("branch_writes = \"shared\"").branch_writes;
        assert_eq!(shared, MemoryBranchWrites::Shared);
    }

    #[test]
    fn cloud_is_read_as_it_is_spelled_and_allows_by_default() {
        let read = |text: &str| toml::from_str::<MemorySettings>(text);
        assert_eq!(read("").unwrap(), MemorySettings::default());
        assert_eq!(read("").unwrap().cloud, MemoryCloud::Allow);
        for cloud in [
            MemoryCloud::Allow,
            MemoryCloud::IndexOnly,
            MemoryCloud::Deny,
        ] {
            let text = format!("cloud = \"{}\"", cloud.as_str());
            assert_eq!(read(&text).unwrap().cloud, cloud, "{text}");
        }
        assert!(read("cloud = \"sometimes\"").is_err());
    }
}
