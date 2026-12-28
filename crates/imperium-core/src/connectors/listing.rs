//! The daemon's connector, plugin and skill inventory.

use std::path::{Path, PathBuf};

use imperium_config::McpServerSettings;
use imperium_protocol::methods::{
    AgentFileInfo, McpListResult, McpServerInfo, McpStatus, PluginInfo, SkillInfo,
};

use super::{DaemonState, Duration, current, info, to_wire};

/// `mcp.list`.
pub(crate) fn list(state: &DaemonState) -> McpListResult {
    inventory(state, None)
}

/// The local user's inventory includes a sanitized summary of active session connectors.
pub(crate) fn list_with_runtime(state: &DaemonState) -> McpListResult {
    inventory(state, Some(&state.connector_status().runtime))
}

fn inventory(state: &DaemonState, runtime: Option<&imperium_mcp::McpRuntime>) -> McpListResult {
    let mut problems = Vec::new();
    let settings = current(state).unwrap_or_else(|error| {
        problems.push(error.message);
        (*state.settings()).clone()
    });
    let servers = settings
        .mcp
        .servers
        .iter()
        .map(|(name, server)| {
            let mut row = info(state, name, server);
            if server.enabled
                && row.status.missing_secrets.is_empty()
                && let Some(status) = runtime.and_then(|runtime| runtime.status(name))
            {
                let error = status.error();
                row.status.state = match status {
                    imperium_mcp::RuntimeStatus::Starting => "untested",
                    imperium_mcp::RuntimeStatus::Connected => "connected",
                    _ => "error",
                }
                .into();
                row.status.error = error.map(str::to_owned);
                row.status.checked_at = None;
                if status == imperium_mcp::RuntimeStatus::NeedsSignIn
                    && row.status.sign_in.is_none()
                {
                    row.status.sign_in = Some("needs_sign_in".into());
                }
            }
            row
        })
        .collect::<Vec<_>>();
    let mut servers = servers;
    servers.push(builtin(state, settings.mcp.builtin.lookup.enabled));

    let config_dir = state.paths().config_dir();
    let mut plugin_dirs = vec![config_dir.join("plugins")];
    plugin_dirs.extend(settings.extensions.plugin_dirs.iter().cloned());
    let (plugins, mut plugin_problems) = imperium_extensions::plugins::discover(
        &plugin_dirs,
        Duration::from_secs(60),
        &imperium_extensions::plugins::agent_installed_folders(&plugin_dirs),
    );
    problems.append(&mut plugin_problems);

    let mut skill_dirs = vec![(config_dir.join("skills"), "user".to_string())];
    skill_dirs.extend(
        plugins
            .iter()
            .map(|plugin| (plugin.skills_dir(), plugin.origin())),
    );
    // Skills an agent installed and the user has not approved are not loaded: they are listed
    // after the others, with why, so the desktop app can offer to approve them.
    let skill_gate =
        crate::skill_records::gate(state.paths(), crate::plugin_records::production_verifier());
    let withheld_dirs: Vec<PathBuf> = skill_gate
        .withheld
        .iter()
        .map(|withheld| withheld.folder.clone())
        .collect();
    let (skills, mut skill_problems) =
        imperium_extensions::skills::discover_gated(&skill_dirs, &withheld_dirs, &skill_gate.agent);
    problems.append(&mut skill_problems);
    let held: Vec<(imperium_extensions::Skill, String)> = skill_gate
        .withheld
        .iter()
        .filter_map(|withheld| {
            let (found, _) = imperium_extensions::skills::discover_gated(
                &[],
                &[],
                std::slice::from_ref(&withheld.folder),
            );
            found
                .into_iter()
                .next()
                .map(|skill| (skill, withheld.reason.clone()))
        })
        .collect();

    // Named agents of plugins and the user (a project's are loaded per session, for trusted
    // projects only).
    let agent_folders = agent_folders(&plugins, &settings.extensions.disabled_plugins, config_dir);
    let (agents, mut agent_problems) = imperium_extensions::agents::discover(&agent_folders);
    problems.append(&mut agent_problems);

    let gate =
        crate::plugin_records::gate(state.paths(), crate::plugin_records::production_verifier());
    let plugins = plugins
        .iter()
        .map(|plugin| {
            let record = crate::plugin_records::record_for(state.paths(), &plugin.root);
            let withheld = gate
                .withheld
                .iter()
                .find(|withheld| withheld.folder == plugin.root);
            PluginInfo {
                id: record.as_ref().and_then(|record| record.id.clone()),
                origin: record.as_ref().map(|record| record.origin.as_str().into()),
                withheld: withheld.is_some(),
                withheld_reason: withheld.map(|withheld| withheld.reason.clone()),
                name: plugin.name.clone(),
                root: plugin.root.display().to_string(),
                enabled: !settings.extensions.disabled_plugins.contains(&plugin.name),
                skills: count(&plugin.skills_dir(), |path| path.join("SKILL.md").is_file()),
                commands: count(&plugin.commands_dir(), |path| {
                    path.extension().is_some_and(|extension| extension == "md")
                }),
                hooks: u32::try_from(plugin.hooks.len()).unwrap_or(u32::MAX),
                servers: plugin
                    .servers
                    .iter()
                    .map(|server| server.name.clone())
                    .collect(),
                installed_from: crate::extension_install::read_source(&plugin.root),
            }
        })
        .collect();
    McpListResult {
        servers,
        plugins,
        skills: skills
            .into_iter()
            .map(|skill| (skill, None))
            .chain(
                held.into_iter()
                    .map(|(skill, reason)| (skill, Some(reason))),
            )
            .map(|(skill, withheld_reason)| SkillInfo {
                name: skill.name,
                description: skill.description,
                installed_from: crate::extension_install::read_source(&skill.dir),
                origin: skill.origin,
                dir: skill.dir.display().to_string(),
                withheld_reason,
            })
            .collect(),
        agents: agents
            .into_iter()
            .map(|agent| AgentFileInfo {
                name: agent.name,
                description: agent.description,
                origin: agent.origin,
                path: agent.path.display().to_string(),
                tools: agent.tools,
                model: agent.model,
            })
            .collect(),
        user_file: state.paths().user_config_file().display().to_string(),
        problems,
    }
}

/// Where named agents are read from, lowest precedence first: enabled plugins' `agents/`, then the
/// user's.
pub(super) fn agent_folders(
    plugins: &[imperium_extensions::plugins::Plugin],
    disabled: &[String],
    config_dir: &Path,
) -> Vec<imperium_extensions::AgentFolder> {
    let mut folders: Vec<imperium_extensions::AgentFolder> = plugins
        .iter()
        .filter(|plugin| !disabled.contains(&plugin.name))
        .map(|plugin| imperium_extensions::AgentFolder::new(plugin.agents_dir(), plugin.origin()))
        .collect();
    folders.push(imperium_extensions::AgentFolder::new(
        config_dir.join("agents"),
        "user",
    ));
    folders
}

/// Entries of `dir` that `keep` accepts.
fn count(dir: &Path, keep: impl Fn(&PathBuf) -> bool) -> u32 {
    let found = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| keep(&entry.path()))
                .count()
        })
        .unwrap_or(0);
    u32::try_from(found).unwrap_or(u32::MAX)
}

/// The row of the server Imperium ships, which no `[mcp.servers]` entry holds.
fn builtin(state: &DaemonState, enabled: bool) -> McpServerInfo {
    let config: McpServerSettings = serde_json::from_value(serde_json::json!({
        "command": "imperium-core",
        "args": ["lookup-serve"],
        "enabled": enabled,
    }))
    .expect("a fixed server entry");
    McpServerInfo {
        name: imperium_mcp::BUILTIN_LOOKUP.into(),
        config: to_wire(&config),
        status: McpStatus {
            state: if enabled { "untested" } else { "disabled" }.into(),
            tools: Vec::new(),
            error: None,
            checked_at: None,
            missing_secrets: Vec::new(),
            sign_in: None,
            needs_scope: None,
        },
        builtin: true,
        builtin_state: Some(crate::lookup_server::state(
            state.paths().data_dir(),
            enabled,
        )),
    }
}
