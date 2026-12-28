//! The global `[permissions]` table: path grants outside environments and allow / ask / deny
//! rules on tool calls (see docs/05-tools-and-isolation.md#permissions). Like
//! [`crate::set_user_setting`], saving keeps the file's comments, formatting, and unknown keys,
//! and a change that leaves the configuration invalid is undone.
//!
//! ```toml
//! [permissions]
//! grants = [{ path = "~/.cargo", mode = "read_write" }, { path = "~/.rustup", mode = "read" }]
//! rules = [
//!   { tool = "run_command", pattern = "cargo test", action = "allow" },
//!   { tool = "*", pattern = "**/.env", action = "deny" },
//! ]
//! ```
//!
//! The same table also takes Claude Code's three rule lists and its folder list, read in every
//! scope beside the older `rules`:
//!
//! ```toml
//! [permissions]
//! allow = ["Bash(cargo test *)", "Read(~/.cargo/**)", "WebFetch(domain:docs.rs)"]
//! ask = ["Bash(git push *)"]
//! deny = ["Read(./.env)", "Bash(cargo publish *)"]
//! additionalDirectories = ["~/.rustup"]
//! ```
//!
//! The lists are kept as the text written. They are checked and matched by `imperium-policy`,
//! which this crate does not depend on, and decide calls beside the older `rules` (deny, then
//! ask, then allow, across every scope).

use imperium_api::{PathGrant, PathMode, PermissionMode, PermissionRule, RuleAction, SubagentPush};
use serde::{Deserialize, Serialize};
use toml_edit::{Array, InlineTable, Item, Table, Value};

use crate::auto_mode::{AutoClassifier, only_defaults};
use crate::registry::edit_user_file;
use crate::{Paths, SetError};

/// Grants and rules that apply to every session, beside its environment's own.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PermissionSettings {
    /// Refuse the `full` mode everywhere. Only the user's own config.toml and the environment
    /// set it.
    pub disable_bypass_mode: bool,
    /// Refuse the `auto` mode everywhere. Only the user's own config.toml and the environment
    /// set it.
    pub disable_auto_mode: bool,
    pub grants: Vec<PathGrant>,
    pub rules: Vec<PermissionRule>,
    /// Claude Code's `allow` list (`Bash(cargo test *)`), as written.
    pub allow: Vec<String>,
    /// Claude Code's `ask` list, as written.
    pub ask: Vec<String>,
    /// Claude Code's `deny` list, as written.
    pub deny: Vec<String>,
    /// Folders the agent may read and write beside the environment's own (`~` is the home
    /// folder), as Claude Code's `additionalDirectories`.
    #[serde(rename = "additionalDirectories", alias = "additional_directories")]
    pub additional_directories: Vec<String>,
    /// Allow rules converted from an older `rules` entry that would allow more than the entry did,
    /// or let a command run any code: kept, shown in the migration report, and not applied until
    /// the user moves one to `allow`.
    pub needs_review: Vec<String>,
    /// The permission mode new sessions start in (`ask`, `default`, `auto`, `accept_edits`,
    /// `plan`, `full`); each session can change its own.
    pub mode: PermissionMode,
    /// What a subagent's `git push` does: `deny` (the default) refuses it in every mode, `ask`
    /// asks the user each time. The root agent is not affected.
    pub subagent_push: SubagentPush,
    /// The read-only command set (`ls`, `cat`, `grep`, `git status`, ...) runs without a rule,
    /// its path arguments still checked. Off until the user turns it on; `user_only`.
    pub read_only_commands: bool,
    /// A command with a redirect may match an allow rule once every target passes the `Edit` or
    /// `Read` check. Off until the user turns it on; `user_only`.
    pub check_redirect_targets: bool,
    /// `accept_edits` also runs in-scope `mkdir`, `touch`, `mv`, `cp`, `rm`, `rmdir` and `sed -i`
    /// (applied with the modes' stage; read and kept until then). Off until the user turns it
    /// on; `user_only`.
    pub accept_edits_commands: bool,
    /// `[permissions.auto]`: the classifier behind the `auto` mode.
    pub auto: AutoPermissionSettings,
}

impl PermissionSettings {
    /// The setting that turns `mode` off here, if one does.
    pub fn disabled_by(&self, mode: imperium_api::PermissionMode) -> Option<&'static str> {
        use imperium_api::PermissionMode::{Auto, Full};
        match mode {
            Full if self.disable_bypass_mode => Some("permissions.disable_bypass_mode"),
            Auto if self.disable_auto_mode => Some("permissions.disable_auto_mode"),
            _ => None,
        }
    }

    /// `mode`, or `default` when the user turned it off.
    pub fn allowed_mode(&self, mode: imperium_api::PermissionMode) -> imperium_api::PermissionMode {
        match self.disabled_by(mode) {
            Some(_) => imperium_api::PermissionMode::Default,
            None => mode,
        }
    }
}

/// `[permissions.auto]`: the classifier that decides, in `auto` mode, whether a call that would
/// ask the user may run (see docs/05-tools-and-isolation.md#auto-mode-implemented).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct AutoPermissionSettings {
    /// The model that classifies: a model table `id` or `<endpoint>:<model>` spec of a row in
    /// the table. Unset, routing picks the cheapest basic-tier model, on this machine when the
    /// session's model runs here. A named hosted row is refused for a session whose model is
    /// local (the call would leave the machine), and the user is asked instead.
    pub model: Option<String>,
    /// A model whose refusals were removed ([`crate::refusals_removed`]) that may classify all
    /// the same, as a model table `id` or a spec. It enables nothing alone: each session asks
    /// the user, who alone may answer, before that model decides anything. Unset, no such model
    /// ever classifies.
    pub flagged_model: Option<String>,
    /// Seconds one classification may take, a local model's loading included; a late answer is
    /// an ask.
    pub timeout_s: u64,
    /// Consecutive classifications that ended in an ask or an error after which the classifier
    /// rests for `cooldown_s` seconds and every call asks; 0 never rests.
    pub max_fallbacks: u32,
    /// Seconds the classifier rests after `max_fallbacks` fallbacks in a row.
    pub cooldown_s: u64,
    /// Which classifier decides: `v1` (the default) allows or asks, `v2` allows or refuses by the
    /// four lists below. `user_only`, like the rest of this table.
    pub classifier: AutoClassifier,
    /// `v2`: no allow rule lets a command run without the classifier while the session is in
    /// `auto`. Off, only the broad ones are left out.
    pub classify_all_shell: bool,
    /// `v2`: what is blocked whatever the user said, in plain words. `"$defaults"` stands for the
    /// built-in entries, here and in the next three lists ([`crate::AutoModeLists`]).
    pub hard_deny: Vec<String>,
    /// `v2`: what is blocked unless `allow` covers it or the user named that exact action.
    pub soft_deny: Vec<String>,
    /// `v2`: what may run although `soft_deny` may cover it.
    pub allow: Vec<String>,
    /// `v2`: what is trusted and what is sensitive around the project.
    pub environment: Vec<String>,
}

impl Default for AutoPermissionSettings {
    fn default() -> Self {
        AutoPermissionSettings {
            model: None,
            flagged_model: None,
            timeout_s: 20,
            max_fallbacks: 3,
            cooldown_s: 300,
            classifier: AutoClassifier::V1,
            classify_all_shell: false,
            hard_deny: only_defaults(),
            soft_deny: only_defaults(),
            allow: only_defaults(),
            environment: only_defaults(),
        }
    }
}

/// Replaces the user file's `[permissions]` grants and rules (an empty list removes its key).
/// Returns them as loaded back.
pub fn save_permissions(
    paths: &Paths,
    permissions: &PermissionSettings,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<PermissionSettings, SetError> {
    let config = edit_user_file(paths, env, |document| {
        if document.get("permissions").is_none() {
            document.insert("permissions", Item::Table(Table::new()));
        }
        let table = document
            .get_mut("permissions")
            .and_then(Item::as_table_like_mut)
            .ok_or("permissions in the user config is not a table")?;
        let grants: Array = permissions.grants.iter().map(grant_value).collect();
        let rules: Array = permissions.rules.iter().map(rule_value).collect();
        for (key, list) in [("grants", grants), ("rules", rules)] {
            if list.is_empty() {
                table.remove(key);
            } else {
                table.insert(key, Item::Value(Value::Array(multiline(list))));
            }
        }
        if table.is_empty() {
            document.remove("permissions");
        }
        Ok(())
    })?;
    Ok(config.settings().map_err(SetError::Rejected)?.permissions)
}

/// The keys of the new-shape lists, in the order they are written.
const LIST_KEYS: [&str; 5] = [
    "allow",
    "ask",
    "deny",
    "additionalDirectories",
    "needs_review",
];

/// Replaces the user file's `[permissions]` rule lists (`allow`, `ask`, `deny`,
/// `additionalDirectories`, `needs_review`; an empty list removes its key) and nothing else:
/// grants, the older `rules`, the mode, `[permissions.auto]`, comments and unknown keys stay as
/// they are. Returns the permissions as loaded back.
pub fn save_permission_lists(
    paths: &Paths,
    permissions: &PermissionSettings,
    env: impl IntoIterator<Item = (String, String)>,
) -> Result<PermissionSettings, SetError> {
    let config = edit_user_file(paths, env, |document| {
        if document.get("permissions").is_none() {
            document.insert("permissions", Item::Table(Table::new()));
        }
        let table = document
            .get_mut("permissions")
            .and_then(Item::as_table_like_mut)
            .ok_or("permissions in the user config is not a table")?;
        let lists = [
            &permissions.allow,
            &permissions.ask,
            &permissions.deny,
            &permissions.additional_directories,
            &permissions.needs_review,
        ];
        for (key, list) in LIST_KEYS.into_iter().zip(lists) {
            if list.is_empty() {
                table.remove(key);
            } else {
                let array: Array = list.iter().map(|text| Value::from(text.trim())).collect();
                table.insert(key, Item::Value(Value::Array(multiline(array))));
            }
        }
        if table.is_empty() {
            document.remove("permissions");
        }
        Ok(())
    })?;
    Ok(config.settings().map_err(SetError::Rejected)?.permissions)
}

/// One item per line, so the file stays readable as lists grow.
fn multiline(mut list: Array) -> Array {
    for item in list.iter_mut() {
        item.decor_mut().set_prefix("\n  ");
    }
    list.set_trailing("\n");
    list.set_trailing_comma(true);
    list
}

fn grant_value(grant: &PathGrant) -> Value {
    let mut table = InlineTable::new();
    table.insert("path", grant.path.trim().into());
    let mode = match grant.mode {
        PathMode::Read => "read",
        PathMode::ReadWrite => "read_write",
    };
    table.insert("mode", mode.into());
    Value::InlineTable(table)
}

fn rule_value(rule: &PermissionRule) -> Value {
    let mut table = InlineTable::new();
    table.insert("tool", rule.tool.trim().into());
    if !rule.pattern.trim().is_empty() {
        table.insert("pattern", rule.pattern.trim().into());
    }
    let action = match rule.action {
        RuleAction::Allow => "allow",
        RuleAction::Ask => "ask",
        RuleAction::Deny => "deny",
    };
    table.insert("action", action.into());
    Value::InlineTable(table)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project's file never sets the override, and neither does the environment of a process
    /// an agent's command started. What the user's own file sets still needs the session's
    /// confirmation (the engine's `auto_permission` tests).
    #[test]
    fn a_project_file_or_an_agents_environment_never_sets_the_flagged_classifier() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let table = "[permissions.auto]\nflagged_model = 'llamacpp:x-abliterated'\n";
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join(".imperium")).unwrap();
        std::fs::write(project.join(".imperium").join("config.toml"), table).unwrap();
        let env = [
            (
                "IMPERIUM_PERMISSIONS__AUTO__FLAGGED_MODEL",
                "'llamacpp:x-abliterated'",
            ),
            ("IMPERIUM_SPAWNED_BY_DAEMON", "1"),
        ]
        .map(|(name, value)| (name.to_string(), value.to_string()));
        let loaded = |env: Vec<(String, String)>| {
            crate::load(&paths, Some(&project), env)
                .unwrap()
                .settings()
                .unwrap()
                .permissions
                .auto
                .flagged_model
        };
        assert_eq!(loaded(Vec::new()), None);
        assert_eq!(loaded(env.to_vec()), None);
        std::fs::write(paths.user_config_file(), table).unwrap();
        assert_eq!(
            loaded(Vec::new()).as_deref(),
            Some("llamacpp:x-abliterated")
        );
    }

    #[test]
    fn permissions_round_trip_through_the_user_file_keeping_comments() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "# my settings\n[agents]\nmax_steps = 12\n",
        )
        .unwrap();
        let wanted = PermissionSettings {
            grants: vec![PathGrant {
                path: "~/.cargo".into(),
                mode: PathMode::ReadWrite,
            }],
            rules: vec![
                PermissionRule {
                    tool: "run_command".into(),
                    pattern: "cargo test".into(),
                    action: RuleAction::Allow,
                },
                PermissionRule {
                    tool: "*".into(),
                    pattern: String::new(),
                    action: RuleAction::Ask,
                },
            ],
            mode: PermissionMode::Default,
            subagent_push: SubagentPush::Deny,
            auto: AutoPermissionSettings::default(),
            ..PermissionSettings::default()
        };
        let saved = save_permissions(&paths, &wanted, Vec::new()).unwrap();
        assert_eq!(saved, wanted);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("# my settings"), "{text}");
        assert!(text.contains("max_steps = 12"), "{text}");
        assert!(text.contains(r#"mode = "read_write""#), "{text}");

        let cleared = save_permissions(&paths, &PermissionSettings::default(), Vec::new()).unwrap();
        assert_eq!(cleared, PermissionSettings::default());
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("[permissions]"), "{text}");
    }

    #[test]
    fn both_shapes_round_trip_keeping_comments_and_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.user_config_file(),
            "# my settings\n[permissions]\n# my rules\nmode = \"plan\"\nrules = [\n  { tool = \"run_command\", pattern = \"cargo test\", action = \"allow\" },\n]\n",
        )
        .unwrap();

        // The new lists load beside the older rules.
        let lists = PermissionSettings {
            allow: vec!["Bash(cargo test *)".into(), "Read(~/.cargo/**)".into()],
            ask: vec!["Bash(git push *)".into()],
            deny: vec!["Read(./.env)".into()],
            additional_directories: vec!["~/.rustup".into()],
            needs_review: vec!["Bash(npm run test*)".into()],
            ..PermissionSettings::default()
        };
        let saved = save_permission_lists(&paths, &lists, Vec::new()).unwrap();
        assert_eq!(saved.allow, lists.allow);
        assert_eq!(saved.ask, lists.ask);
        assert_eq!(saved.deny, lists.deny);
        assert_eq!(saved.additional_directories, lists.additional_directories);
        assert_eq!(saved.needs_review, lists.needs_review);
        assert_eq!(saved.rules.len(), 1, "the older rules are untouched");
        assert_eq!(saved.mode, PermissionMode::Plan);
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(text.contains("# my settings"), "{text}");
        assert!(text.contains("# my rules"), "{text}");
        assert!(text.contains("additionalDirectories"), "{text}");

        // Saving the older shape leaves the lists alone.
        let again = save_permissions(&paths, &saved, Vec::new()).unwrap();
        assert_eq!(again, saved);

        // Emptying the lists removes their keys and keeps the rest.
        let emptied = PermissionSettings {
            allow: Vec::new(),
            ask: Vec::new(),
            deny: Vec::new(),
            additional_directories: Vec::new(),
            needs_review: Vec::new(),
            ..saved
        };
        let cleared = save_permission_lists(&paths, &emptied, Vec::new()).unwrap();
        assert_eq!(cleared.rules.len(), 1);
        assert!(cleared.allow.is_empty() && cleared.deny.is_empty());
        let text = std::fs::read_to_string(paths.user_config_file()).unwrap();
        assert!(!text.contains("allow ="), "{text}");
        assert!(text.contains("# my rules"), "{text}");
        assert!(text.contains("mode = \"plan\""), "{text}");
    }

    #[test]
    fn the_folder_list_also_reads_its_snake_case_name() {
        let settings: PermissionSettings =
            toml::from_str("additional_directories = [\"~/a\"]\nallow = [\"Read\"]").unwrap();
        assert_eq!(settings.additional_directories, ["~/a"]);
        assert_eq!(settings.allow, ["Read"]);
    }

    #[test]
    fn a_disabled_mode_falls_back_to_default() {
        use imperium_api::PermissionMode::{Auto, Default, Full};
        let settings = PermissionSettings {
            disable_bypass_mode: true,
            ..PermissionSettings::default()
        };
        assert_eq!(settings.allowed_mode(Full), Default);
        assert_eq!(settings.allowed_mode(Auto), Auto);
        assert!(settings.disabled_by(Full).is_some());
    }
}
