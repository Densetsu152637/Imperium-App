//! What a Ratio harness's host reads of the session: its skills, plugins, MCP servers and
//! artefacts, and the user's read-only marks on MCP tools.

use super::*;

/// What a harness's host reads of the session, for the agent the harness runs as.
pub(super) struct RatioReads {
    shared: Arc<Shared>,
    workspace: Workspace,
    agent: String,
    /// The providers the agent is offered tools from.
    providers: Vec<Arc<dyn ToolProvider>>,
}

impl crate::ratio::SessionReads for RatioReads {
    fn skills(&self) -> Vec<crate::ratio::SkillFact> {
        let loaded = lock(&self.shared.loaded_skills);
        self.shared
            .extensions
            .skills
            .iter()
            .filter(|skill| skill.model_invocable)
            .map(|skill| {
                let name = skill.full_name();
                crate::ratio::SkillFact {
                    loaded: skill.eager || loaded.contains(&(self.agent.clone(), name.clone())),
                    name,
                    description: skill.description.clone(),
                    origin: match skill.origin.split(':').next() {
                        Some("plugin" | "pack") => "plugin",
                        Some("project") => "project",
                        Some("builtin") => "builtin",
                        _ => "user",
                    },
                }
            })
            .collect()
    }

    fn plugins(&self) -> Vec<crate::ratio::PluginFact> {
        let extensions = &self.shared.extensions;
        extensions
            .installed
            .iter()
            .map(|plugin| crate::ratio::PluginFact {
                // Another plugin of the same name may be the active one.
                active: plugin.enabled
                    && !plugin.withheld
                    && extensions.plugins.is_active(&plugin.name),
                name: plugin.name.clone(),
                description: plugin.description.clone(),
                origin: plugin.origin,
                enabled: plugin.enabled,
                withheld: plugin.withheld,
                has_harnesses: plugin.has_harnesses,
            })
            .collect()
    }

    fn mcp_tools(&self) -> Vec<(String, String)> {
        let plugins = Arc::clone(&self.shared.extensions.plugins) as Arc<dyn ToolProvider>;
        self.providers
            .iter()
            .chain([&plugins])
            .flat_map(|provider| {
                provider.specs().into_iter().filter_map(move |spec| {
                    let server = provider.server_of(&spec.name)?;
                    Some((server, spec.name))
                })
            })
            .collect()
    }

    fn exists(&self, path: &str) -> Option<bool> {
        if self.workspace.runtime().is_some() {
            return None;
        }
        self.workspace.resolve(path).ok().map(|path| path.exists())
    }

    fn store(&self, text: &str) -> String {
        self.shared.artefacts.store(text)
    }

    fn artefact(&self, id: &str) -> Option<Arc<str>> {
        self.shared.artefacts.get(id)
    }
}

impl Agent {
    /// The session as the harness's host reads it.
    pub(super) fn ratio_reads(&self) -> RatioReads {
        RatioReads {
            shared: Arc::clone(&self.shared),
            workspace: self.workspace.clone(),
            agent: self.id.clone(),
            providers: self.providers(ToolGroup::External).cloned().collect(),
        }
    }

    /// The class table of a harness turn: only the user's own configuration marks an outside
    /// server's tool read-only.
    pub(in crate::agent) fn ratio_classes(&self) -> crate::ratio::ClassTable {
        self.providers(ToolGroup::External)
            .flat_map(|provider| {
                let specs = provider.specs().into_iter();
                specs.filter(move |spec| provider.marked_read_only(&spec.name))
            })
            .fold(crate::ratio::ClassTable::default(), |table, spec| {
                table.read_only_mcp(&spec.name)
            })
    }
}
