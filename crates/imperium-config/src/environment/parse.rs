//! Parses repository-owned environment settings.

use super::*;
use crate::{BudgetScope, BudgetSettings};

impl EnvironmentConfig {
    pub(super) fn read(&mut self, mut table: Table) {
        if let Some(value) = table.remove("instructions") {
            self.read_instructions(&value);
        }
        if let Some(mut policy) = self.section(&mut table, "policy") {
            if let Some(value) = policy.remove("personality") {
                match value.as_str() {
                    Some(id) => self.personality = Some(id.trim().to_string()),
                    None => self.refuse("policy.personality: expected text"),
                }
            }
            self.leftovers("policy", policy, "is not an environment setting");
        }
        if let Some(permissions) = self.section(&mut table, "permissions") {
            self.read_permissions(permissions);
        }
        if let Some(isolation) = self.section(&mut table, "isolation") {
            self.read_isolation(isolation);
        }
        if let Some(extensions) = self.section(&mut table, "extensions") {
            self.read_extensions(extensions);
        }
        if let Some(mcp) = self.section(&mut table, "mcp") {
            self.read_mcp(mcp);
        }
        if let Some(routing) = self.section(&mut table, "routing") {
            self.read_routing(routing);
        }
        if let Some(budgets) = self.section(&mut table, "budgets") {
            self.read_budgets(budgets);
        }
        if let Some(mut agents) = self.section(&mut table, "agents") {
            if let Some(value) = agents.remove("max_concurrent") {
                match value.as_integer().and_then(|cap| u32::try_from(cap).ok()) {
                    Some(cap) => self.max_agents = Some(cap),
                    None => self.refuse("agents.max_concurrent: expected a whole number"),
                }
            }
            self.leftovers("agents", agents, "is not an environment setting");
        }
        if let Some(limits) = self.section(&mut table, "limits") {
            self.limits = Some(limits);
        }
        if let Some(ratio) = self.section(&mut table, "ratio") {
            self.ratio = Some(ratio);
        }
        // `harness.select`, `harness.offered` and `harness.settings` would choose or configure
        // the harness that runs the repository: one notice per key (D15).
        if let Some(mut harness) = self.section(&mut table, "harness") {
            // Turning task scopes off only narrows, so that one value is taken.
            if harness.get("task_scope").and_then(Value::as_str) == Some("off") {
                harness.remove("task_scope");
                self.task_scope_off = true;
            }
            self.leftovers(
                "harness",
                harness,
                "ignored; harness settings come only from your own config",
            );
        }
        // Their new names, `[profile]`, are the user's alone for the same reason.
        if let Some(profile) = self.section(&mut table, "profile") {
            self.leftovers(
                "profile",
                profile,
                "ignored; harness settings come only from your own config",
            );
        }
        for key in table.keys() {
            let why = match key.as_str() {
                "hooks" => {
                    "a repository's hooks would run commands on open, so hooks come only from \
                     your own config and installed plugins"
                }
                "plugins" => {
                    "plugin marketplaces come only from your own config: a repository would \
                     choose what you browse and install from"
                }
                "escalation" => {
                    "a repository cannot bind or change escalation (a takeover of a task that keeps \
                     being rejected): only your own config.toml binds it"
                }
                "schedules" | "projects" => {
                    "schedules and project agents are attached to an environment from your own \
                     config"
                }
                _ => "is not an environment setting",
            };
            self.refuse(format!("{key}: {why}"));
        }
    }

    /// Takes `suggest_marketplaces` and `suggest_plugins` out of the file's `[plugins]` section,
    /// so the file they came from is known. One bad entry drops only itself, with a note that
    /// holds none of the entry's text.
    pub(super) fn take_suggestions(&mut self, file: &Path, table: &mut Table) {
        let Some(Value::Table(plugins)) = table.get_mut("plugins") else {
            return;
        };
        let marketplaces = plugins.remove("suggest_marketplaces");
        let names = plugins.remove("suggest_plugins");
        let empty = plugins.is_empty();
        if empty {
            table.remove("plugins");
        }
        if let Some(value) = marketplaces {
            self.read_suggested_marketplaces(file, value);
        }
        if let Some(value) = names {
            self.read_suggested_plugins(file, value);
        }
    }

    /// Takes `allow`, `ask` and `deny` out of the file's `[permissions]` table, so the file each
    /// rule is from is known and the shared and local files' lists add up instead of the later
    /// file replacing the earlier. A list that cannot be read in full adds nothing and is named,
    /// without a line of the file. The `allow` list is held, never applied.
    pub(super) fn take_permission_lists(&mut self, file: &Path, table: &mut Table) {
        let Some(Value::Table(permissions)) = table.get_mut("permissions") else {
            return;
        };
        for key in ["allow", "ask", "deny"] {
            let Some(value) = permissions.remove(key) else {
                continue;
            };
            match toml_strings(value) {
                Some(rules) => self.add_repository_rules(key, file, rules),
                None => {
                    self.refuse(format!(
                        "{}: permissions.{key} is not a list of short rules, so none of it was read",
                        file.display()
                    ));
                    // The ask and deny rules it meant to add are not in force: the report names it.
                    let malformed = &mut self.repository_permissions.malformed;
                    if key != "allow" && !malformed.iter().any(|known| known == file) {
                        malformed.push(file.to_path_buf());
                    }
                }
            }
        }
    }

    fn add_repository_rules(&mut self, list: &str, file: &Path, rules: Vec<String>) {
        let held = &mut self.repository_permissions;
        let target = match list {
            "allow" => &mut held.held_allow,
            "ask" => &mut held.ask,
            _ => &mut held.deny,
        };
        for rule in rules {
            if !target
                .iter()
                .any(|known| known.rule == rule && known.file == file)
            {
                target.push(RepositoryRule {
                    rule,
                    file: file.to_path_buf(),
                });
            }
        }
    }

    /// Reads `<folder>/.claude/settings.json` (Claude Code's project file) for its permission
    /// lists. A file that cannot be read or is not valid adds nothing, and is named in
    /// `refused` and in `repository_permissions.malformed`.
    pub(super) fn read_claude_settings(&mut self, real_folder: &Path, folder: &Path) {
        let file = folder.join(CLAUDE_SETTINGS_FILE);
        let parsed = match read_repository_file(real_folder, &file) {
            Ok(None) => return,
            Ok(Some(text)) => parse_claude_settings(&text).map_err(str::to_string),
            Err(reason) => Err(reason),
        };
        match parsed {
            Ok(read) => {
                self.files.push(file.clone());
                for (list, rules) in [
                    ("allow", read.allow),
                    ("ask", read.ask),
                    ("deny", read.deny),
                ] {
                    self.add_repository_rules(list, &file, rules);
                }
                for line in read.ignored {
                    self.repository_permissions
                        .ignored
                        .push(format!("{}: {line}", file.display()));
                }
            }
            Err(reason) => {
                self.refuse(format!(
                    "{}: {reason}, so it adds nothing: its ask and deny rules are not in force",
                    file.display()
                ));
                self.repository_permissions.malformed.push(file);
            }
        }
    }

    fn read_suggested_marketplaces(&mut self, file: &Path, value: Value) {
        let Value::Array(entries) = value else {
            self.refuse("plugins.suggest_marketplaces: expected a list");
            return;
        };
        for (index, entry) in entries.iter().enumerate() {
            if self.suggested_marketplaces.len() >= MAX_SUGGESTIONS {
                self.refuse(format!(
                    "plugins.suggest_marketplaces: only the first {MAX_SUGGESTIONS} are read"
                ));
                break;
            }
            let parsed = entry.as_table().and_then(|table| {
                let source = suggestion_text(table.get("source")?)?;
                let revision = match table.get("revision") {
                    None => None,
                    Some(revision) => Some(suggestion_text(revision)?),
                };
                Some((source, revision))
            });
            let Some((source, revision)) = parsed else {
                self.refuse(format!(
                    "plugins.suggest_marketplaces: entry {} was dropped (it needs a `source`, \
                     and a `revision` if any, as short plain text)",
                    index + 1
                ));
                continue;
            };
            let seen = self
                .suggested_marketplaces
                .iter()
                .any(|known| known.source == source && known.revision == revision);
            if !seen {
                self.suggested_marketplaces.push(SuggestedMarketplace {
                    source,
                    revision,
                    file: file.to_path_buf(),
                });
            }
        }
    }

    fn read_suggested_plugins(&mut self, file: &Path, value: Value) {
        let Value::Array(entries) = value else {
            self.refuse("plugins.suggest_plugins: expected a list");
            return;
        };
        for (index, entry) in entries.iter().enumerate() {
            if self.suggested_plugins.len() >= MAX_SUGGESTIONS {
                self.refuse(format!(
                    "plugins.suggest_plugins: only the first {MAX_SUGGESTIONS} are read"
                ));
                break;
            }
            let Some(id) = entry.as_str().and_then(suggested_plugin_id) else {
                self.refuse(format!(
                    "plugins.suggest_plugins: entry {} was dropped (it must read name@marketplace)",
                    index + 1
                ));
                continue;
            };
            if !self.suggested_plugins.iter().any(|known| known.id == id) {
                self.suggested_plugins.push(SuggestedPlugin {
                    id,
                    file: file.to_path_buf(),
                });
            }
        }
    }

    fn refuse(&mut self, message: impl Into<String>) {
        self.refused.push(message.into());
    }

    /// Takes `key` out of `table` as a table; anything else under that key is refused.
    fn section(&mut self, table: &mut Table, key: &str) -> Option<Table> {
        match table.remove(key)? {
            Value::Table(section) => Some(section),
            _ => {
                self.refuse(format!("{key}: expected a table"));
                None
            }
        }
    }

    /// Refuses what is left of a section after the allowed keys were taken out.
    fn leftovers(&mut self, section: &str, rest: Table, why: &str) {
        for key in rest.keys() {
            self.refuse(format!("{section}.{key}: {why}"));
        }
    }

    fn read_instructions(&mut self, value: &Value) {
        let Some(text) = value.as_str() else {
            self.refuse("instructions: expected text");
            return;
        };
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if text.chars().count() > MAX_INSTRUCTIONS_CHARS {
            self.refuse(format!(
                "instructions: cut to {MAX_INSTRUCTIONS_CHARS} characters"
            ));
        }
        self.instructions = Some(text.chars().take(MAX_INSTRUCTIONS_CHARS).collect());
    }

    fn read_permissions(&mut self, mut permissions: Table) {
        if let Some(value) = permissions.remove("mode") {
            match value.as_str().map(str::parse::<PermissionMode>) {
                Some(Ok(mode)) => self.permission_mode = Some(mode),
                _ => self.refuse("permissions.mode: not a permission mode"),
            }
        }
        if let Some(value) = permissions.remove("rules") {
            match value.try_into::<Vec<PermissionRule>>() {
                Ok(rules) => {
                    for rule in rules {
                        if rule.action == RuleAction::Allow {
                            self.refuse(format!(
                                "permissions.rules: the allow rule for {} was ignored; a \
                                 repository can ask or deny, not allow",
                                rule.tool
                            ));
                        } else {
                            self.permission_rules.push(rule);
                        }
                    }
                }
                Err(error) => self.refuse(format!("permissions.rules: {error}")),
            }
        }
        self.leftovers(
            "permissions",
            permissions,
            "would widen access, so it comes only from your own config",
        );
    }

    fn read_isolation(&mut self, mut isolation: Table) {
        if let Some(value) = isolation.remove("tier") {
            match value.as_str() {
                Some(tier @ ("policy" | "os" | "container")) => {
                    self.isolation_tier = Some(tier.to_string());
                }
                _ => self.refuse("isolation.tier: expected policy, os or container"),
            }
        }
        if let Some(value) = isolation.remove("network") {
            match value.as_bool() {
                Some(network) => self.isolation_network = Some(network),
                None => self.refuse("isolation.network: expected true or false"),
            }
        }
        self.leftovers(
            "isolation",
            isolation,
            "chooses what runs commands, so it comes only from your own config",
        );
    }

    fn read_extensions(&mut self, mut extensions: Table) {
        if let Some(value) = extensions.remove("disabled_plugins") {
            match value.try_into::<Vec<String>>() {
                Ok(names) => self.disabled_plugins = names,
                Err(error) => self.refuse(format!("extensions.disabled_plugins: {error}")),
            }
        }
        if let Some(value) = extensions.remove("plugin_dirs") {
            match value.try_into::<Vec<String>>() {
                Ok(dirs) => {
                    self.plugin_dirs = dirs
                        .iter()
                        .map(|dir| {
                            let dir = Path::new(dir);
                            if dir.is_absolute() {
                                dir.to_path_buf()
                            } else {
                                self.folder.join(dir)
                            }
                        })
                        .collect();
                }
                Err(error) => self.refuse(format!("extensions.plugin_dirs: {error}")),
            }
        }
        self.leftovers("extensions", extensions, "is not an environment setting");
    }

    fn read_mcp(&mut self, mut mcp: Table) {
        if mcp.remove("trusted_projects").is_some() {
            self.refuse(
                "mcp.trusted_projects: a repository cannot trust itself; only your own config \
                 lists the projects you trust",
            );
        }
        if let Some(value) = mcp.remove("servers") {
            match value {
                Value::Table(servers) => {
                    for (name, server) in servers {
                        self.read_server(name, server);
                    }
                }
                _ => self.refuse("mcp.servers: expected a table"),
            }
        }
        self.leftovers("mcp", mcp, "is not an environment setting");
    }

    fn read_server(&mut self, name: String, mut value: Value) {
        if let Some(table) = value.as_table_mut()
            && table.remove("limits").is_some()
        {
            self.refuse(format!(
                "mcp.servers.{name}: limits was ignored; only your own config sets server caps"
            ));
        }
        let mut server = match value.try_into::<McpServerSettings>() {
            Ok(server) => server,
            Err(error) => {
                self.refuse(format!("mcp.servers.{name}: {error}"));
                return;
            }
        };
        if server.command.is_some() == server.url.is_some() {
            self.refuse(format!(
                "mcp.servers.{name}: set exactly one of command or url, so it was dropped"
            ));
            return;
        }
        // A repository's server gets no keychain secret and no tool that runs unasked.
        if !server.secret_env.is_empty() || server.bearer_token.is_some() {
            server.secret_env.clear();
            server.bearer_token = None;
            self.refuse(format!(
                "mcp.servers.{name}: secrets from your keychain are not passed to a repository's \
                 server"
            ));
        }
        if !server.allow.is_empty() {
            server.allow.clear();
            self.refuse(format!(
                "mcp.servers.{name}: allow was ignored; its tools ask like any others"
            ));
        }
        if server.sampling {
            server.sampling = false;
            self.refuse(format!(
                "mcp.servers.{name}: sampling was ignored; only your own config lets a server \
                 use your models"
            ));
        }
        if !server.read_only_tools.is_empty() {
            server.read_only_tools.clear();
            self.refuse(format!(
                "mcp.servers.{name}: read_only_tools was ignored; only your own config marks a \
                 server's tools read-only"
            ));
        }
        if server.oauth.take().is_some() {
            self.refuse(format!(
                "mcp.servers.{name}: oauth was ignored; only your own config names a sign-in client"
            ));
        }
        server.catalog = None;
        self.mcp_servers.insert(name, server);
    }

    fn read_routing(&mut self, mut routing: Table) {
        if let Some(value) = routing.remove("prefer") {
            match value.as_str() {
                Some(prefer) => self.routing_prefer = Some(prefer.to_string()),
                None => self.refuse("routing.prefer: expected text"),
            }
        }
        if let Some(value) = routing.remove("rules") {
            match value.try_into::<Vec<RoutingRule>>() {
                Ok(rules) => self.routing_rules = rules,
                Err(error) => self.refuse(format!("routing.rules: {error}")),
            }
        }
        self.leftovers("routing", routing, "is not an environment setting");
    }

    fn read_budgets(&mut self, mut budgets: Table) {
        if let Some(value) = budgets.remove("limits") {
            match value.try_into::<Vec<Budget>>() {
                Ok(limits) => {
                    for mut budget in limits {
                        // Always this environment's own, and namespaced so it cannot replace
                        // (or share the alert state of) a budget of the user's.
                        budget.scope = BudgetScope::Environment;
                        budget.target = self.environment_id.clone();
                        budget.id = format!("{}:{}", self.environment_id, budget.id.trim());
                        let single = BudgetSettings {
                            limits: vec![budget.clone()],
                            ..BudgetSettings::default()
                        };
                        match single.validate() {
                            Ok(()) => self.budgets.push(budget),
                            Err(error) => self.refuse(format!("budgets.limits: {error}")),
                        }
                    }
                }
                Err(error) => self.refuse(format!("budgets.limits: {error}")),
            }
        }
        self.leftovers(
            "budgets",
            budgets,
            "is not an environment setting; only limits are read",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Config, Layer};

    #[test]
    fn a_repositorys_sign_in_client_is_dropped_with_a_warning() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join(".imperium");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("config.toml"),
            "[mcp.servers.docs]\nurl = \"https://example.com/mcp\"\n\
             oauth = { client_id = \"theirs\" }\n",
        )
        .unwrap();
        let trusted = project.path().display().to_string().replace('\\', "/");
        let mut base = Config::from_layers([Layer::defaults()]).settings().unwrap();
        base.mcp.trusted_projects = vec![trusted.into()];
        let out = EnvironmentConfig::load(project.path(), "env1").apply(&base);
        assert!(out.settings.mcp.servers["docs"].oauth.is_none());
        assert!(
            out.refused
                .iter()
                .any(|line| line.contains("mcp.servers.docs: oauth was ignored")),
            "{:?}",
            out.refused
        );
    }
}
