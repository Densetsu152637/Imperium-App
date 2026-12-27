//! Path grants and permission rules: the global ones in the user config (`[permissions]`), each
//! environment's in `environments.json`, the rule handles running sessions check calls against
//! (so a change applies from their next call), the `permissions.*` methods, and one-click
//! presets for common package caches and toolchains, resolved for this machine.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError, RwLock};

use imperium_api::{PathGrant, PathMode, PermissionRule, RuleAction};
use imperium_config::{EnvironmentConfig, PermissionSettings, RepositoryRule, repository_trust};
use imperium_policy::permissions::{
    Permissions, RULES_NOT_APPLIED, SharedLists, SharedRules, home_dir, over_broad_rule,
    parse_lists, validate_grant, validate_rule, validate_rule_shape,
};
use imperium_policy::{AgentProfile, Allowlist, ProfileRules};
use imperium_protocol::agents::{AgentPermissions, ToolAccess};
use imperium_protocol::jsonrpc::{ErrorObject, codes};
use imperium_protocol::methods::{EnvironmentUpdateParams, UNSORTED_ENVIRONMENT};
use imperium_protocol::permissions as wire;

use crate::state::DaemonState;
use imperium_api::PermissionMode;

/// The rules sessions hold, kept current as the user changes them.
#[derive(Debug, Default)]
pub struct PermissionStore {
    global_rules: SharedRules,
    /// The user's `allow`, `ask` and `deny` lists, parsed.
    global_lists: SharedLists,
    global_grants: RwLock<Vec<PathGrant>>,
    environments: Mutex<HashMap<String, SharedRules>>,
    /// Each persistent agent's profile, by agent id: the handle its sessions (and the sessions
    /// and subagents they start) hold, so a change applies to them at once.
    agents: Mutex<HashMap<String, (AgentProfile, AgentPermissions)>>,
}

impl PermissionStore {
    pub fn new(settings: &PermissionSettings) -> Self {
        PermissionStore {
            global_rules: SharedRules::new(settings.rules.clone()),
            global_lists: SharedLists::new(user_lists(settings)),
            global_grants: RwLock::new(settings.grants.clone()),
            environments: Mutex::default(),
            agents: Mutex::default(),
        }
    }

    /// The agent's profile handle, set to `permissions` (made on first use). Every session of
    /// the agent holds the same handle.
    pub fn agent_profile(&self, agent_id: &str, permissions: &AgentPermissions) -> AgentProfile {
        let mut agents = self.agents.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = agents
            .entry(agent_id.to_string())
            .or_insert_with(|| (AgentProfile::default(), permissions.clone()));
        entry.1 = permissions.clone();
        entry.0.set(profile_rules(permissions));
        entry.0.clone()
    }

    /// The profile handle of an agent that was started in this run, with the profile as the
    /// protocol carries it, if there is one.
    pub fn known_agent(&self, agent_id: &str) -> Option<(AgentProfile, AgentPermissions)> {
        self.agents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(agent_id)
            .cloned()
    }

    /// Applies a changed profile to the agent's running sessions.
    pub fn set_agent(&self, agent_id: &str, permissions: &AgentPermissions) {
        self.agent_profile(agent_id, permissions);
    }

    /// The global grants as last saved.
    pub fn global_grants(&self) -> Vec<PathGrant> {
        self.global_grants
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Applies the user's `allow`, `ask` and `deny` lists to running sessions (the settings
    /// changed).
    pub(crate) fn set_lists(&self, settings: &PermissionSettings) {
        self.global_lists.set(user_lists(settings));
        self.global_lists
            .set_directories(settings.additional_directories.clone());
    }

    pub(crate) fn set_global(&self, settings: &PermissionSettings) {
        self.global_rules.set(settings.rules.clone());
        self.set_lists(settings);
        *self
            .global_grants
            .write()
            .unwrap_or_else(PoisonError::into_inner) = settings.grants.clone();
    }

    /// The rules for a session in environment `id` (whose saved rules are `rules`), or the global
    /// rules alone without an environment.
    pub fn for_session(&self, environment: Option<(&str, &[wire::PermissionRule])>) -> Permissions {
        let local = match environment {
            Some((id, rules)) => self
                .environments
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(id.to_string())
                .or_insert_with(|| SharedRules::new(rules.iter().map(rule_from_wire).collect()))
                .clone(),
            None => SharedRules::default(),
        };
        Permissions::new(self.global_rules.clone(), local)
            .with_user_lists(self.global_lists.clone())
    }

    /// Applies an environment's saved rules to its running sessions.
    pub fn set_environment(&self, id: &str, rules: &[wire::PermissionRule]) {
        let rules: Vec<PermissionRule> = rules.iter().map(rule_from_wire).collect();
        self.environments
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id.to_string())
            .or_default()
            .set(rules);
    }
}

/// The user's `allow`, `ask` and `deny` lists, parsed; an entry that cannot be used is logged
/// and skipped (`needs_review` is never applied).
fn user_lists(settings: &PermissionSettings) -> imperium_policy::rules::RuleSet {
    let (rules, skipped) = parse_lists(&settings.allow, &settings.ask, &settings.deny);
    for line in skipped {
        tracing::warn!(rule = %line, "a permission rule in the user config is not applied");
    }
    rules
}

// ---- conversions between the wire and the tools' shapes ----

pub(crate) fn grant_from_wire(grant: &wire::PathGrant) -> PathGrant {
    PathGrant {
        path: grant.path.trim().to_string(),
        mode: match grant.mode {
            wire::PathMode::Read => PathMode::Read,
            wire::PathMode::ReadWrite => PathMode::ReadWrite,
        },
    }
}

fn grant_to_wire(grant: &PathGrant) -> wire::PathGrant {
    wire::PathGrant {
        path: grant.path.clone(),
        mode: match grant.mode {
            PathMode::Read => wire::PathMode::Read,
            PathMode::ReadWrite => wire::PathMode::ReadWrite,
        },
    }
}

pub(crate) fn rule_from_wire(rule: &wire::PermissionRule) -> PermissionRule {
    PermissionRule {
        tool: rule.tool.trim().to_string(),
        pattern: rule.pattern.trim().to_string(),
        action: match rule.action {
            wire::RuleAction::Allow => RuleAction::Allow,
            wire::RuleAction::Ask => RuleAction::Ask,
            wire::RuleAction::Deny => RuleAction::Deny,
        },
    }
}

fn rule_to_wire(rule: &PermissionRule) -> wire::PermissionRule {
    wire::PermissionRule {
        tool: rule.tool.clone(),
        pattern: rule.pattern.clone(),
        action: match rule.action {
            RuleAction::Allow => wire::RuleAction::Allow,
            RuleAction::Ask => wire::RuleAction::Ask,
            RuleAction::Deny => wire::RuleAction::Deny,
        },
    }
}

/// A set as sent, trimmed and checked; an invalid grant or rule is refused with the reason. A
/// new allow rule that would let a command run any code is refused ([`validate_rule`]); one
/// already in `saved` (the set it replaces) is kept, so the rest of the set can still change.
pub(crate) fn checked(
    set: &wire::PermissionSet,
    saved: &[wire::PermissionRule],
) -> Result<wire::PermissionSet, String> {
    let mut grants: Vec<wire::PathGrant> = Vec::new();
    for grant in &set.grants {
        validate_grant(&grant_from_wire(grant))?;
        let grant = grant_to_wire(&grant_from_wire(grant));
        if !grants.iter().any(|known| known.path == grant.path) {
            grants.push(grant);
        }
    }
    let mut rules: Vec<wire::PermissionRule> = Vec::new();
    let saved: Vec<wire::PermissionRule> = saved
        .iter()
        .map(|rule| rule_to_wire(&rule_from_wire(rule)))
        .collect();
    for rule in &set.rules {
        let rule = rule_to_wire(&rule_from_wire(rule));
        if saved.contains(&rule) {
            validate_rule_shape(&rule_from_wire(&rule))?;
        } else {
            validate_rule(&rule_from_wire(&rule))?;
        }
        // A later rule for the same tool and pattern replaces an earlier one.
        rules.retain(|known| !(known.tool == rule.tool && known.pattern == rule.pattern));
        rules.push(rule);
    }
    Ok(wire::PermissionSet { grants, rules })
}

// ---- agent permission profiles ----

/// The rules the tools enforce for a profile as the protocol carries it.
pub(crate) fn profile_rules(permissions: &AgentPermissions) -> ProfileRules {
    let list = |access: ToolAccess, names: &[String]| match access {
        ToolAccess::All => Allowlist::All,
        ToolAccess::None => Allowlist::none(),
        ToolAccess::Named => Allowlist::Named(names.to_vec()),
    };
    ProfileRules {
        mcp: list(permissions.mcp, &permissions.mcp_servers),
        plugins: list(permissions.plugins, &permissions.plugin_names),
        local_files_only: permissions.local_files_only,
    }
}

/// The stricter of two modes ([`PermissionMode::ALL`] goes from the strictest to the loosest).
pub(crate) fn stricter(a: PermissionMode, b: PermissionMode) -> PermissionMode {
    // `ask` asks for allow-listed calls and `dont_ask` runs them: only `plan` is within both.
    if matches!(
        (a, b),
        (PermissionMode::Ask, PermissionMode::DontAsk)
            | (PermissionMode::DontAsk, PermissionMode::Ask)
    ) {
        return PermissionMode::Plan;
    }
    PermissionMode::ALL
        .into_iter()
        .find(|mode| *mode == a || *mode == b)
        .unwrap_or(PermissionMode::Plan)
}

/// The strictest profile there is: local files only, no servers, no plugins.
pub(crate) fn strictest_agent_permissions() -> AgentPermissions {
    AgentPermissions {
        mcp: ToolAccess::None,
        plugins: ToolAccess::None,
        local_files_only: true,
        ..AgentPermissions::default()
    }
}

/// Most names one allowlist may hold, and the longest name.
const MAX_ALLOWED_NAMES: usize = 100;
const MAX_NAME_CHARS: usize = 200;

fn checked_names(label: &str, names: &[String]) -> Result<Vec<String>, String> {
    let mut checked: Vec<String> = Vec::new();
    for name in names {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        if name.chars().count() > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return Err(format!("{label}: {name:?} is not a valid name"));
        }
        if !checked.iter().any(|known| known.eq_ignore_ascii_case(name)) {
            checked.push(name.to_string());
        }
    }
    if checked.len() > MAX_ALLOWED_NAMES {
        return Err(format!("{label}: at most {MAX_ALLOWED_NAMES} names"));
    }
    Ok(checked)
}

/// One allowlist as sent, normalised: names are trimmed and deduplicated (ignoring case), kept
/// only for `named`, and `named` with no name is `none`.
fn checked_list(
    label: &str,
    access: ToolAccess,
    names: &[String],
) -> Result<(ToolAccess, Vec<String>), String> {
    let names = checked_names(label, names)?;
    Ok(match access {
        ToolAccess::Named if names.is_empty() => (ToolAccess::None, Vec::new()),
        ToolAccess::Named => (ToolAccess::Named, names),
        other => (other, Vec::new()),
    })
}

/// An agent's profile as sent, checked and normalised; an invalid one is refused with the reason.
pub(crate) fn checked_agent_permissions(
    permissions: &AgentPermissions,
) -> Result<AgentPermissions, String> {
    let (mcp, mcp_servers) =
        checked_list("mcp_servers", permissions.mcp, &permissions.mcp_servers)?;
    let (plugins, plugin_names) = checked_list(
        "plugin_names",
        permissions.plugins,
        &permissions.plugin_names,
    )?;
    Ok(AgentPermissions {
        mcp,
        mcp_servers,
        plugins,
        plugin_names,
        local_files_only: permissions.local_files_only,
    })
}

fn invalid(message: impl Into<String>) -> ErrorObject {
    ErrorObject::new(codes::INVALID_PARAMS, message.into())
}

fn saved(state: &DaemonState) -> Result<PermissionSettings, ErrorObject> {
    imperium_config::load(state.paths(), None, std::env::vars())
        .and_then(|config| config.settings())
        .map(|settings| settings.permissions)
        .map_err(|error| ErrorObject::new(codes::INTERNAL_ERROR, error.to_string()))
}

fn result(settings: &PermissionSettings) -> wire::PermissionsResult {
    wire::PermissionsResult {
        global: wire::PermissionSet {
            grants: settings.grants.iter().map(grant_to_wire).collect(),
            rules: settings.rules.iter().map(rule_to_wire).collect(),
        },
        presets: presets(),
    }
}

/// `permissions.get`.
pub(crate) fn get(state: &DaemonState) -> Result<wire::PermissionsResult, ErrorObject> {
    Ok(result(&saved(state)?))
}

/// `permissions.set`: saves the global grants and rules and applies the rules at once.
pub(crate) fn set(
    state: &DaemonState,
    params: wire::PermissionSet,
) -> Result<wire::PermissionsResult, ErrorObject> {
    let current: Vec<wire::PermissionRule> = saved(state)?.rules.iter().map(rule_to_wire).collect();
    let set = checked(&params, &current).map_err(invalid)?;
    let settings = PermissionSettings {
        grants: set.grants.iter().map(grant_from_wire).collect(),
        rules: set.rules.iter().map(rule_from_wire).collect(),
        // Saving writes only the grants and rules; the mode is `config.set` `permissions.mode`.
        ..PermissionSettings::default()
    };
    let saved = imperium_config::save_permissions(state.paths(), &settings, std::env::vars())
        .map_err(|error| invalid(error.to_string()))?;
    let mut live = (*state.settings()).clone();
    live.permissions = saved.clone();
    imperium_config::apply_team_file(state.paths().config_dir(), &mut live);
    state.permissions().set_global(&live.permissions);
    tracing::info!(
        grants = saved.grants.len(),
        rules = saved.rules.len(),
        "a client changed the global permissions"
    );
    Ok(result(&saved))
}

/// `permissions.scoped_get`: the rules as written, by where they come from. The repository's are
/// its own text: its `allow` rules are listed as held until the user's record trusts them.
pub(crate) fn scoped_get(
    state: &DaemonState,
    params: wire::PermissionsScopedGetParams,
) -> Result<wire::PermissionsScopedResult, ErrorObject> {
    let user = saved(state)?;
    let mut scopes = vec![wire::ScopedRules {
        scope: wire::RuleScope::User,
        allow: user.allow,
        ask: user.ask,
        deny: user.deny,
        held: Vec::new(),
        needs_review: user.needs_review,
    }];
    if let Some(id) = params.environment_id {
        let env = state
            .environments()
            .find(&id)
            .map_err(|error| invalid(error.to_string()))?;
        scopes.push(environment_rules(&env.permissions.rules));
        if !env.runtime.is_remote()
            && let Some(folder) = env.folders.first()
        {
            scopes.push(repository_scope(state, Path::new(folder), &env.id));
        }
    }
    Ok(wire::PermissionsScopedResult { scopes })
}

/// An environment's rules as strings: `tool` or `tool(pattern)`.
fn environment_rules(rules: &[wire::PermissionRule]) -> wire::ScopedRules {
    let list = |action: wire::RuleAction| {
        rules
            .iter()
            .filter(|rule| rule.action == action)
            .map(|rule| match rule.pattern.as_str() {
                "" => rule.tool.clone(),
                pattern => format!("{}({pattern})", rule.tool),
            })
            .collect()
    };
    wire::ScopedRules {
        scope: wire::RuleScope::Environment,
        allow: list(wire::RuleAction::Allow),
        ask: list(wire::RuleAction::Ask),
        deny: list(wire::RuleAction::Deny),
        held: Vec::new(),
        needs_review: Vec::new(),
    }
}

/// The reverse of [`environment_rules`], deny last so it wins over the same rule elsewhere.
fn environment_rules_from(
    allow: &[String],
    ask: &[String],
    deny: &[String],
) -> Result<Vec<wire::PermissionRule>, String> {
    let mut rules = Vec::new();
    for (action, list) in [
        (wire::RuleAction::Allow, allow),
        (wire::RuleAction::Ask, ask),
        (wire::RuleAction::Deny, deny),
    ] {
        for text in list {
            let text = text.trim();
            let (tool, pattern) = match text.split_once('(') {
                Some((tool, rest)) => (
                    tool,
                    rest.strip_suffix(')')
                        .ok_or_else(|| format!("`{text}` has no closing parenthesis"))?,
                ),
                None => (text, ""),
            };
            rules.push(wire::PermissionRule {
                tool: tool.trim().to_string(),
                pattern: pattern.to_string(),
                action,
            });
        }
    }
    Ok(rules)
}

fn repository_scope(state: &DaemonState, folder: &Path, id: &str) -> wire::ScopedRules {
    let read = EnvironmentConfig::load(folder, id)
        .repository_permissions()
        .clone();
    let strings = |rules: &[RepositoryRule]| -> Vec<String> {
        rules.iter().map(|rule| rule.rule.clone()).collect()
    };
    let trusted = repository_trust::rules_hash(folder, &read.held_allow).is_some_and(|hash| {
        repository_trust::is_trusted(
            state.paths().data_dir(),
            state.secrets().as_ref(),
            folder,
            &hash,
        )
    });
    let (allow, held) = if trusted {
        (strings(&read.held_allow), Vec::new())
    } else {
        (Vec::new(), strings(&read.held_allow))
    };
    wire::ScopedRules {
        scope: wire::RuleScope::Repository,
        allow,
        ask: strings(&read.ask),
        deny: strings(&read.deny),
        held,
        needs_review: Vec::new(),
    }
}

/// Refuses a rule that was not saved before and cannot be applied.
fn check_new_lines(
    user: &PermissionSettings,
    params: &wire::PermissionsScopedSetParams,
) -> Result<(), String> {
    let new = |list: &[String], saved: &[String]| -> Vec<String> {
        list.iter()
            .filter(|line| !saved.contains(line))
            .cloned()
            .collect()
    };
    let (_, skipped) = parse_lists(
        &new(&params.allow, &user.allow),
        &new(&params.ask, &user.ask),
        &new(&params.deny, &user.deny),
    );
    match skipped.first() {
        Some(line) => Err(format!("a rule cannot be used: {line}")),
        None => Ok(()),
    }
}

/// `permissions.scoped_set`: replaces one scope's lists. The user's older `rules` and grants stay
/// as they are; a repository's rules are its files', never written here.
pub(crate) fn scoped_set(
    state: &DaemonState,
    params: wire::PermissionsScopedSetParams,
) -> Result<wire::PermissionsScopedResult, ErrorObject> {
    match params.scope {
        wire::RuleScope::User => {
            let mut settings = saved(state)?;
            check_new_lines(&settings, &params).map_err(invalid)?;
            // A rule moved to `allow` no longer waits for review.
            settings
                .needs_review
                .retain(|line| !params.allow.contains(line));
            settings.allow = params.allow;
            settings.ask = params.ask;
            settings.deny = params.deny;
            let saved =
                imperium_config::save_permission_lists(state.paths(), &settings, std::env::vars())
                    .map_err(|error| invalid(error.to_string()))?;
            // The running lists are the file's with the team's laid over them, as `set` applies.
            let mut live = (*state.settings()).clone();
            live.permissions = saved;
            imperium_config::apply_team_file(state.paths().config_dir(), &mut live);
            state.permissions().set_lists(&live.permissions);
        }
        wire::RuleScope::Environment => {
            let id = params
                .environment_id
                .as_deref()
                .ok_or_else(|| invalid("name the environment"))?;
            let env = state
                .environments()
                .find(id)
                .map_err(|error| invalid(error.to_string()))?;
            let set = wire::PermissionSet {
                grants: env.permissions.grants.clone(),
                rules: environment_rules_from(&params.allow, &params.ask, &params.deny)
                    .map_err(invalid)?,
            };
            let set = checked(&set, &env.permissions.rules).map_err(invalid)?;
            update_environment(state, &env.id, set)?;
        }
        wire::RuleScope::Repository => {
            return Err(invalid(
                "a repository's rules are in its own files: edit them there",
            ));
        }
    }
    tracing::info!("a client changed permission rule lists");
    scoped_get(
        state,
        wire::PermissionsScopedGetParams {
            environment_id: params.environment_id,
        },
    )
}

/// `permissions.add_rule`: one rule into an environment (given, or the session's) or the global
/// rules, replacing a rule for the same tool and pattern. Refused for a session in no project: it
/// has no rules of its own, and a global one would reach every project.
pub(crate) fn add_rule(
    state: &DaemonState,
    params: wire::PermissionAddRuleParams,
) -> Result<wire::PermissionAddRuleResult, ErrorObject> {
    validate_rule(&rule_from_wire(&params.rule)).map_err(invalid)?;
    match rule_environment(state, &params)? {
        Some(id) => {
            let env = state
                .environments()
                .find(&id)
                .map_err(|error| invalid(error.to_string()))?;
            let mut permissions = env.permissions.clone();
            permissions.rules.push(params.rule);
            update_environment(state, &env.id, permissions)?;
            Ok(wire::PermissionAddRuleResult {
                environment_id: Some(env.id),
            })
        }
        None => {
            let mut current = result(&saved(state)?).global;
            current.rules.push(params.rule);
            set(state, current)?;
            Ok(wire::PermissionAddRuleResult {
                environment_id: None,
            })
        }
    }
}

/// The environment `add_rule` keeps the rule in: the one named or the session's, `None` for the
/// global rules.
fn rule_environment(
    state: &DaemonState,
    params: &wire::PermissionAddRuleParams,
) -> Result<Option<String>, ErrorObject> {
    Ok(match (&params.environment_id, &params.session_id) {
        (Some(id), _) => Some(id.clone()),
        (None, Some(session_id)) => {
            let session = state
                .session(session_id)
                .ok_or_else(|| invalid(format!("no session {session_id:?}")))?;
            let environment = state.summary(&session).environment_id;
            if environment.as_deref() == Some(UNSORTED_ENVIRONMENT) {
                return Err(invalid(
                    "this session is in no project, so there is nowhere to keep a rule for it \
                     alone: allow this call only, or add a global rule in Settings",
                ));
            }
            environment
        }
        (None, None) => None,
    })
}

/// Whether adding this rule would take away a saved deny rule for the same tool and pattern.
pub(crate) fn replaces_a_deny(
    state: &DaemonState,
    params: &wire::PermissionAddRuleParams,
) -> Result<bool, ErrorObject> {
    let rule = rule_to_wire(&rule_from_wire(&params.rule));
    if rule.action == wire::RuleAction::Deny {
        return Ok(false);
    }
    let kept: Vec<wire::PermissionRule> = match rule_environment(state, params)? {
        Some(id) => {
            state
                .environments()
                .find(&id)
                .map_err(|error| invalid(error.to_string()))?
                .permissions
                .rules
        }
        None => saved(state)?.rules.iter().map(rule_to_wire).collect(),
    };
    Ok(kept
        .iter()
        .map(|saved| rule_to_wire(&rule_from_wire(saved)))
        .any(|saved| {
            saved.action == wire::RuleAction::Deny
                && saved.tool == rule.tool
                && saved.pattern == rule.pattern
        }))
}

/// Saves an environment's grants and rules, applies the rules to its running sessions, and
/// tells every client.
fn update_environment(
    state: &DaemonState,
    id: &str,
    permissions: wire::PermissionSet,
) -> Result<(), ErrorObject> {
    state
        .environments()
        .update(EnvironmentUpdateParams {
            id: id.to_string(),
            permissions: Some(permissions),
            ..Default::default()
        })
        .map_err(|error| invalid(error.to_string()))?;
    state.environment_permissions_changed(id);
    Ok(())
}

// ---- presets ----

/// Common caches and toolchains, resolved for this machine: writable for caches, read-only for
/// toolchains. Paths in the home folder are written with `~` so the configuration travels.
pub(crate) fn presets() -> Vec<wire::PathPreset> {
    let home = home_dir().map(PathBuf::from);
    let env = |name: &str| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
    };
    let in_home = |rest: &str| home.as_ref().map(|home| home.join(rest));
    let local_app_data = env("LOCALAPPDATA");
    let cache_root = if cfg!(target_os = "macos") {
        in_home("Library/Caches")
    } else {
        env("XDG_CACHE_HOME").or_else(|| in_home(".cache"))
    };
    let windows = cfg!(windows);
    let os_cache = |windows_rest: &str, unix_rest: &str| -> Option<PathBuf> {
        if windows {
            local_app_data.as_ref().map(|base| base.join(windows_rest))
        } else {
            cache_root.as_ref().map(|base| base.join(unix_rest))
        }
    };
    let go_cache = env("GOMODCACHE")
        .or_else(|| {
            env("GOPATH").map(|gopath| {
                // GOPATH may list several folders; the module cache is in the first.
                let first = std::env::split_paths(&gopath).next().unwrap_or(gopath);
                first.join("pkg").join("mod")
            })
        })
        .or_else(|| in_home("go/pkg/mod"));
    let pnpm_store = if windows {
        local_app_data.as_ref().map(|base| base.join("pnpm/store"))
    } else if cfg!(target_os = "macos") {
        in_home("Library/pnpm/store")
    } else {
        env("XDG_DATA_HOME")
            .map(|base| base.join("pnpm/store"))
            .or_else(|| in_home(".local/share/pnpm/store"))
    };
    let candidates: Vec<(&str, &str, Option<PathBuf>, wire::PathMode)> = vec![
        (
            "cargo",
            "Cargo registry and tools (~/.cargo)",
            env("CARGO_HOME").or_else(|| in_home(".cargo")),
            wire::PathMode::ReadWrite,
        ),
        (
            "rustup",
            "Rust toolchains (rustup)",
            env("RUSTUP_HOME").or_else(|| in_home(".rustup")),
            wire::PathMode::Read,
        ),
        (
            "npm",
            "npm cache",
            env("npm_config_cache").or_else(|| {
                if windows {
                    local_app_data.as_ref().map(|base| base.join("npm-cache"))
                } else {
                    in_home(".npm")
                }
            }),
            wire::PathMode::ReadWrite,
        ),
        ("pnpm", "pnpm store", pnpm_store, wire::PathMode::ReadWrite),
        (
            "yarn",
            "Yarn cache",
            os_cache(
                "Yarn/Cache",
                if cfg!(target_os = "macos") {
                    "Yarn"
                } else {
                    "yarn"
                },
            ),
            wire::PathMode::ReadWrite,
        ),
        (
            "pip",
            "pip cache",
            env("PIP_CACHE_DIR").or_else(|| os_cache("pip/Cache", "pip")),
            wire::PathMode::ReadWrite,
        ),
        (
            "uv",
            "uv cache",
            env("UV_CACHE_DIR").or_else(|| {
                if windows {
                    local_app_data.as_ref().map(|base| base.join("uv/cache"))
                } else {
                    // uv uses the XDG cache folder on macOS too.
                    env("XDG_CACHE_HOME")
                        .or_else(|| in_home(".cache"))
                        .map(|base| base.join("uv"))
                }
            }),
            wire::PathMode::ReadWrite,
        ),
        ("go", "Go module cache", go_cache, wire::PathMode::ReadWrite),
        (
            "maven",
            "Maven repository (~/.m2)",
            in_home(".m2"),
            wire::PathMode::ReadWrite,
        ),
        (
            "gradle",
            "Gradle caches (~/.gradle)",
            env("GRADLE_USER_HOME").or_else(|| in_home(".gradle")),
            wire::PathMode::ReadWrite,
        ),
        (
            "nuget",
            "NuGet packages",
            env("NUGET_PACKAGES").or_else(|| in_home(".nuget/packages")),
            wire::PathMode::ReadWrite,
        ),
    ];
    candidates
        .into_iter()
        .filter_map(|(id, label, path, mode)| {
            let path = path?;
            Some(wire::PathPreset {
                id: id.into(),
                label: label.into(),
                exists: path.exists(),
                path: shown(&path, home.as_deref()),
                mode,
            })
        })
        .collect()
}

/// A path as written in a grant: `~/…` inside the home folder, with `/` separators there.
fn shown(path: &Path, home: Option<&Path>) -> String {
    if let Some(rest) = home.and_then(|home| path.strip_prefix(home).ok()) {
        let rest = rest.to_string_lossy().replace('\\', "/");
        return if rest.is_empty() {
            "~".into()
        } else {
            format!("~/{rest}")
        };
    }
    path.display().to_string()
}

/// The mode a woken turn runs in: the stricter of `mode` and `ask`. `ask` ignores allow rules and
/// the session's own approvals ("always allow"), asks before every edit, command and tool that
/// would ask, and still applies deny rules and the safety floor; `plan` is stricter still and
/// stays. So `default`, `auto`, `accept_edits` and `full` all become `ask`.
pub(crate) fn capped_mode(mode: imperium_api::PermissionMode) -> imperium_api::PermissionMode {
    match mode {
        imperium_api::PermissionMode::Plan => imperium_api::PermissionMode::Plan,
        // `dont_ask` runs allow-listed calls, which a capped turn must ask for: only `plan`
        // neither runs them nor asks.
        imperium_api::PermissionMode::DontAsk => imperium_api::PermissionMode::Plan,
        _ => imperium_api::PermissionMode::Ask,
    }
}

/// Holds a session capped for one turn that the daemon started from text written by others (a
/// review comment): the session's mode is the stricter of its own and `ask` ([`capped_mode`]),
/// and every call that is not a read asks, whatever the tool's own policy says
/// (`Permissions::cap`). The mode the session had comes back when this is dropped, also on an
/// error, a timeout or a cancelled task, unless the user changed the mode meanwhile (their
/// choice stands). Nothing is pre-approved and no rule is added, so the user's rules and the
/// session's approvals are intact for the turns after. Two caps on one session are refused
/// ([`TurnCap::apply`] returns `None`), so one cannot save the other's capped mode as the mode
/// to give back.
pub(crate) struct TurnCap {
    session: std::sync::Arc<imperium_engine::Session>,
    original: imperium_api::PermissionMode,
    capped: imperium_api::PermissionMode,
    /// False for a session capped for its whole life: its cap is already on and stays on.
    held: bool,
}

impl TurnCap {
    pub(crate) fn apply(session: &std::sync::Arc<imperium_engine::Session>) -> Option<Self> {
        let permissions = session.workspace().permissions();
        if permissions.is_standing() {
            // Capped for good (a replacement session the user took over): the wake runs on
            // that cap, and nothing is taken or given back.
            let mode = session.permission_mode();
            return Some(Self {
                session: std::sync::Arc::clone(session),
                original: mode,
                capped: mode,
                held: false,
            });
        }
        // One step, so two wakes cannot both pass and one save the other's capped mode.
        if !permissions.try_cap() {
            return None;
        }
        let original = session.permission_mode();
        let capped = capped_mode(original);
        // Kept for the gates: a message queued now runs after the cap is gone.
        permissions.set_mode_after_cap(Some(original));
        session.set_permission_mode(capped);
        Some(Self {
            session: std::sync::Arc::clone(session),
            original,
            capped,
            held: true,
        })
    }
}

impl Drop for TurnCap {
    fn drop(&mut self) {
        if !self.held {
            return;
        }
        let permissions = self.session.workspace().permissions();
        permissions.uncap();
        if !permissions.is_capped() && self.session.permission_mode() == self.capped {
            self.session.set_permission_mode(self.original);
        }
        // After the restore, so no gate sees the capped mode with nothing kept.
        permissions.set_mode_after_cap(None);
    }
}

/// The one-time notice naming saved allow rules that would let a command run any code (an
/// interpreter, a shell, a runner or a wrapper: [`over_broad_rule`]), each with the file it is
/// saved in, or none when there are none. Such rules are not applied (the calls they would
/// allow ask instead) and not removed or changed: `global` comes from the user configuration
/// (`global_file`), `environments` from `environments_file`. Each is also logged as a warning.
pub(crate) fn over_broad_rules_notice(
    global: &[PermissionRule],
    global_file: &Path,
    environments: &[imperium_protocol::methods::EnvironmentInfo],
    environments_file: &Path,
) -> Option<String> {
    let mut found = Vec::new();
    let mut check = |rule: &PermissionRule, place: String| {
        if let Some(why) = over_broad_rule(rule) {
            tracing::warn!(
                rule = %format!("{} {}", rule.tool, rule.pattern),
                file = %place,
                "a saved allow rule lets a command run any code ({why}); it is not applied"
            );
            found.push(format!("`{} {}` in {place}", rule.tool, rule.pattern));
        }
    };
    for rule in global {
        check(rule, global_file.display().to_string());
    }
    for env in environments {
        for rule in &env.permissions.rules {
            check(
                &rule_from_wire(rule),
                format!("{} (environment {})", environments_file.display(), env.name),
            );
        }
    }
    if found.is_empty() {
        return None;
    }
    Some(format!(
        "{RULES_NOT_APPLIED}, so the calls they would allow ask instead. Nothing was removed \
         from your settings; review them in Settings → Permissions: {}",
        found.join("; ")
    ))
}

/// The one-time notice naming the places where an environment rule used to override a stricter
/// global rule of equal specificity and now loses to it (deny, then ask, then allow, across every
/// scope), or none. The call now asks or is refused, never the reverse.
pub(crate) fn precedence_notice(
    global: &[PermissionRule],
    environments: &[imperium_protocol::methods::EnvironmentInfo],
) -> Option<String> {
    let mut found = Vec::new();
    for env in environments {
        let own: Vec<PermissionRule> = env.permissions.rules.iter().map(rule_from_wire).collect();
        for line in imperium_policy::migrate::precedence_changes(global, &own) {
            found.push(format!("{line} (environment {})", env.name));
        }
    }
    if found.is_empty() {
        return None;
    }
    Some(format!(
        "Permission rules are now decided as Claude Code decides them: deny, then ask, then \
         allow, across every scope. These calls now ask or are refused where they used to run: {}",
        found.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn saving_the_users_lists_keeps_the_teams_deny_lines_in_force() {
        let home = tempfile::tempdir().unwrap();
        let paths = imperium_config::Paths::under(home.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        std::fs::write(
            paths.config_dir().join("team.toml"),
            "name = \"crew\"\ncommit = \"abc\"\nsettings = \"[permissions]\\ndeny = [\\\"Bash(curl *)\\\"]\\n\"\n",
        )
        .unwrap();
        let settings = imperium_config::Config::from_layers([imperium_config::Layer::defaults()])
            .settings()
            .unwrap();
        let state = crate::DaemonState::new(paths, settings, None);
        super::scoped_set(
            &state,
            super::wire::PermissionsScopedSetParams {
                scope: super::wire::RuleScope::User,
                environment_id: None,
                allow: vec!["Bash(ls *)".into()],
                ask: Vec::new(),
                deny: Vec::new(),
            },
        )
        .unwrap();
        let lists = format!("{:?}", state.permissions().global_lists.get());
        assert!(lists.contains("curl"), "{lists}");
    }

    use imperium_api::PermissionMode;
    use imperium_policy::permissions::{CallKind, Decision, Refusal, decide_call};

    /// A woken turn asks for every edit and command, whatever the session's mode and allow
    /// rules say, and `plan` stays `plan`.
    #[test]
    fn a_capped_turn_asks_for_edits_and_commands_and_plan_stays_plan() {
        for original in [
            PermissionMode::Ask,
            PermissionMode::Default,
            PermissionMode::Auto,
            PermissionMode::AcceptEdits,
            PermissionMode::Full,
        ] {
            let mode = capped_mode(original);
            assert_eq!(mode, PermissionMode::Ask, "{original:?}");
            for kind in [
                CallKind::Edit,
                CallKind::Execute,
                CallKind::Other { asks: true },
            ] {
                for rule in [None, Some(RuleAction::Allow)] {
                    assert_eq!(
                        decide_call(mode, kind, rule, false),
                        Decision::Ask { sticky: false },
                        "{original:?} {kind:?} {rule:?}"
                    );
                }
                // A deny rule still refuses, and the floor still asks.
                assert_eq!(
                    decide_call(mode, kind, Some(RuleAction::Deny), false),
                    Decision::Refuse(Refusal::Rule)
                );
            }
            assert_eq!(
                decide_call(mode, CallKind::Read, None, false),
                Decision::Run
            );
        }
        let plan = capped_mode(PermissionMode::Plan);
        assert_eq!(plan, PermissionMode::Plan);
        assert_eq!(
            decide_call(plan, CallKind::Edit, Some(RuleAction::Allow), false),
            Decision::Refuse(Refusal::Plan)
        );
    }

    use super::*;

    #[test]
    fn presets_resolve_for_this_machine_and_validate() {
        let presets = presets();
        let ids: Vec<&str> = presets.iter().map(|preset| preset.id.as_str()).collect();
        for id in ["cargo", "rustup", "npm", "pip", "uv", "go"] {
            assert!(ids.contains(&id), "{id} missing from {ids:?}");
        }
        for preset in &presets {
            validate_grant(&PathGrant {
                path: preset.path.clone(),
                mode: PathMode::Read,
            })
            .unwrap_or_else(|error| panic!("{}: {error}", preset.id));
        }
        let rustup = presets.iter().find(|preset| preset.id == "rustup").unwrap();
        assert_eq!(rustup.mode, wire::PathMode::Read);
    }

    #[test]
    fn sets_are_checked_and_deduplicated() {
        let rule = |pattern: &str, action| wire::PermissionRule {
            tool: "run_command".into(),
            pattern: pattern.into(),
            action,
        };
        let set = wire::PermissionSet {
            grants: vec![
                wire::PathGrant {
                    path: " ~/.cargo ".into(),
                    mode: wire::PathMode::ReadWrite,
                },
                wire::PathGrant {
                    path: "~/.cargo".into(),
                    mode: wire::PathMode::Read,
                },
            ],
            rules: vec![
                rule("cargo test", wire::RuleAction::Allow),
                rule(" cargo test ", wire::RuleAction::Deny),
            ],
        };
        let clean = checked(&set, &[]).unwrap();
        assert_eq!(clean.grants.len(), 1);
        assert_eq!(clean.grants[0].path, "~/.cargo");
        assert_eq!(
            clean.rules,
            vec![rule("cargo test", wire::RuleAction::Deny)]
        );
        let bad = wire::PermissionSet {
            grants: vec![wire::PathGrant {
                path: "relative".into(),
                mode: wire::PathMode::Read,
            }],
            rules: Vec::new(),
        };
        assert!(checked(&bad, &[]).is_err());

        // A new allow rule that would run any code is refused with the reason; one already
        // saved is kept, so the rest of the set can still change.
        let broad = wire::PermissionSet {
            grants: Vec::new(),
            rules: vec![
                rule("python", wire::RuleAction::Allow),
                rule("git status", wire::RuleAction::Allow),
            ],
        };
        let error = checked(&broad, &[]).unwrap_err();
        assert!(error.contains("run_command python"), "{error}");
        let every = wire::PermissionSet {
            grants: Vec::new(),
            rules: vec![rule("", wire::RuleAction::Allow)],
        };
        assert!(checked(&every, &[]).is_err());
        let kept = checked(&broad, &[rule(" python ", wire::RuleAction::Allow)]).unwrap();
        assert_eq!(kept.rules.len(), 2);
        // Saved as a deny, it is new as an allow.
        assert!(checked(&broad, &[rule("python", wire::RuleAction::Deny)]).is_err());
    }

    #[test]
    fn agent_profiles_are_normalised_and_converted() {
        let clean = checked_agent_permissions(&AgentPermissions {
            mcp: ToolAccess::Named,
            mcp_servers: vec![
                " github ".into(),
                "GitHub".into(),
                "".into(),
                "slack".into(),
            ],
            plugins: ToolAccess::Named,
            plugin_names: vec!["  ".into()],
            local_files_only: false,
        })
        .unwrap();
        assert_eq!(clean.mcp_servers, ["github", "slack"]);
        // A named list with no name allows none.
        assert_eq!(clean.plugins, ToolAccess::None);
        assert!(clean.plugin_names.is_empty());
        // Names are kept only for `named`.
        let all = checked_agent_permissions(&AgentPermissions {
            mcp: ToolAccess::All,
            mcp_servers: vec!["github".into()],
            ..AgentPermissions::default()
        })
        .unwrap();
        assert!(all.mcp_servers.is_empty());
        assert!(
            checked_agent_permissions(&AgentPermissions {
                mcp: ToolAccess::Named,
                mcp_servers: vec!["bad\u{0}name".into()],
                ..AgentPermissions::default()
            })
            .is_err()
        );
        assert!(
            checked_agent_permissions(&AgentPermissions {
                plugins: ToolAccess::Named,
                plugin_names: (0..=MAX_ALLOWED_NAMES).map(|n| format!("p{n}")).collect(),
                ..AgentPermissions::default()
            })
            .is_err()
        );

        assert!(profile_rules(&AgentPermissions::default()).is_unrestricted());
        let rules = profile_rules(&clean);
        assert_eq!(
            rules.mcp,
            Allowlist::Named(vec!["github".into(), "slack".into()])
        );
        assert!(rules.plugins.is_none());
        assert!(!rules.local_files_only);
    }

    #[test]
    fn a_changed_agent_profile_reaches_the_sessions_holding_its_handle() {
        let store = PermissionStore::new(&PermissionSettings::default());
        let locked = AgentPermissions {
            local_files_only: true,
            ..AgentPermissions::default()
        };
        let held = store.agent_profile("a1", &AgentPermissions::default());
        assert!(held.is_unrestricted());
        store.set_agent("a1", &locked);
        assert!(held.local_files_only());
        // Another agent has a handle of its own.
        assert!(
            store
                .agent_profile("a2", &AgentPermissions::default())
                .is_unrestricted()
        );
        // The same agent started again gets the same handle.
        assert_eq!(held, store.agent_profile("a1", &locked));
        assert_eq!(
            store.known_agent("a1").map(|(profile, _)| profile),
            Some(held)
        );
        assert_eq!(store.known_agent("nobody"), None);
    }

    #[test]
    fn the_users_rule_lists_apply_and_changes_reach_running_sessions() {
        let store = PermissionStore::new(&PermissionSettings {
            deny: vec!["Bash(make *)".into()],
            ..PermissionSettings::default()
        });
        let session = store.for_session(None);
        let target = imperium_policy::permissions::Target::Command("make all".into());
        assert_eq!(
            session.evaluate("run_command", &target),
            Some(RuleAction::Deny)
        );
        assert!(!session.removes_tool("web_fetch"));
        store.set_lists(&PermissionSettings {
            allow: vec!["Bash(make *)".into()],
            deny: vec!["WebFetch".into()],
            ..PermissionSettings::default()
        });
        assert_eq!(
            session.evaluate("run_command", &target),
            Some(RuleAction::Allow)
        );
        assert!(session.removes_tool("web_fetch"));
    }

    #[test]
    fn environment_rule_changes_reach_running_sessions() {
        let store = PermissionStore::new(&PermissionSettings::default());
        let saved = [wire::PermissionRule {
            tool: "run_command".into(),
            pattern: "make".into(),
            action: wire::RuleAction::Deny,
        }];
        let session = store.for_session(Some(("env1", &saved)));
        let target = imperium_policy::permissions::Target::Command("make all".into());
        assert_eq!(
            session.evaluate("run_command", &target),
            Some(RuleAction::Deny)
        );
        store.set_environment(
            "env1",
            &[wire::PermissionRule {
                tool: "run_command".into(),
                pattern: "make".into(),
                action: wire::RuleAction::Allow,
            }],
        );
        assert_eq!(
            session.evaluate("run_command", &target),
            Some(RuleAction::Allow)
        );
        store.set_global(&PermissionSettings {
            grants: Vec::new(),
            rules: vec![PermissionRule {
                tool: "run_command".into(),
                pattern: String::new(),
                action: RuleAction::Deny,
            }],
            ..PermissionSettings::default()
        });
        assert_eq!(
            session.evaluate("run_command", &target),
            Some(RuleAction::Deny)
        );
    }

    #[test]
    fn saved_rules_that_run_any_code_are_named_with_their_file() {
        let rule = |tool: &str, pattern: &str, action: RuleAction| PermissionRule {
            tool: tool.into(),
            pattern: pattern.into(),
            action,
        };
        let global = [
            rule("run_command", "python", RuleAction::Allow),
            rule("run_command", "cargo test", RuleAction::Allow),
            rule("run_command", "bash", RuleAction::Deny),
        ];
        let env: imperium_protocol::methods::EnvironmentInfo =
            serde_json::from_value(serde_json::json!({
                "id": "e1",
                "name": "Work",
                "folders": [],
                "permissions": {"rules": [
                    {"tool": "run_command", "pattern": "sudo bash", "action": "allow"},
                    {"tool": "run_command", "pattern": "git status", "action": "allow"},
                ]},
            }))
            .unwrap();
        let notice = super::over_broad_rules_notice(
            &global,
            Path::new("/cfg/config.toml"),
            &[env],
            Path::new("/data/environments.json"),
        )
        .expect("a notice");
        assert!(notice.starts_with(RULES_NOT_APPLIED), "{notice}");
        assert!(notice.contains("ask instead"), "{notice}");
        assert!(notice.contains("`run_command python` in "), "{notice}");
        assert!(notice.contains("config.toml"), "{notice}");
        assert!(notice.contains("`run_command sudo bash` in "), "{notice}");
        assert!(
            notice.contains("environments.json (environment Work)"),
            "{notice}"
        );
        assert!(
            !notice.contains("cargo test") && !notice.contains("git status"),
            "{notice}"
        );
        // Nothing to say: no notice.
        assert!(
            super::over_broad_rules_notice(&global[1..], Path::new("c"), &[], Path::new("e"))
                .is_none()
        );
    }
}
