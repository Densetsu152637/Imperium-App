//! `imperium permissions migrate --dry-run`: how the saved permission rules convert to Claude
//! Code's allow, ask and deny lists, what is held for review, what the repositories' files add,
//! and every change to what runs unasked. It reads the user's `config.toml`, the environments
//! file and each local environment's own files, and writes nothing.

use std::io::{IsTerminal as _, Write as _};

use anyhow::{Context, bail};
use imperium_api::{PermissionRule, RuleAction};
use imperium_config::repository_trust;
use imperium_config::{EnvironmentConfig, Paths, SecretStore, Source};
use imperium_policy::migrate::{
    ReportInput, RepositoryInput, Scope, ScopeInput, report as build_report,
};
use imperium_protocol::methods::EnvironmentInfo;
use imperium_protocol::permissions as wire;
use serde::Deserialize;

/// `imperium permissions trust`: shows the repository's allow rules and records the user's yes.
/// Only at a terminal, so a headless run never trusts.
pub fn trust(folder: Option<String>) -> anyhow::Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!("trusting a repository needs you at a terminal; nothing was trusted");
    }
    let folder = chosen_folder(folder)?;
    let rules = repository_trust::read_allow(&folder, "");
    let Some(hash) = repository_trust::rules_hash(&folder, &rules) else {
        bail!("{} holds no allow rules to trust", folder.display());
    };
    println!("Allow rules of {}:", folder.display());
    for rule in &rules {
        // The repository's text: escaped, so it cannot redraw the question.
        println!(
            "  {}  ({})",
            rule.rule.escape_default(),
            rule.file.display()
        );
    }
    println!(
        "Trusted rules run without asking. Deny and ask rules and the safety floor still come \
         first, and any change to these rules removes the trust."
    );
    print!("Trust exactly these rules? [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !matches!(answer.trim(), "y" | "Y" | "yes") {
        println!("Nothing was trusted.");
        return Ok(());
    }
    let paths = Paths::from_env()?;
    let secrets = imperium_config::AutoSecrets::open(&paths)?;
    repository_trust::trust(paths.data_dir(), &secrets, &folder, &hash)?;
    println!("Trusted.");
    Ok(())
}

/// `imperium permissions revoke`: applies from a running session's next call.
pub fn revoke(folder: Option<String>) -> anyhow::Result<()> {
    let folder = chosen_folder(folder)?;
    let paths = Paths::from_env()?;
    if repository_trust::revoke(paths.data_dir(), &folder)? {
        println!("Trust removed from {}.", folder.display());
    } else {
        println!("{} was not trusted.", folder.display());
    }
    Ok(())
}

/// `imperium permissions list`.
pub fn list() -> anyhow::Result<()> {
    let paths = Paths::from_env()?;
    let secrets = imperium_config::AutoSecrets::open(&paths)?;
    let records = repository_trust::list(paths.data_dir(), &secrets)?;
    if records.is_empty() {
        println!("No repository is trusted.");
    }
    for (record, holds) in records {
        let folder = std::path::Path::new(&record.folder);
        let rules = repository_trust::read_allow(folder, "");
        let current = repository_trust::rules_hash(folder, &rules);
        let state = if !holds {
            "bad signature, trusts nothing"
        } else if current.as_deref() != Some(record.hash.as_str()) {
            "rules changed since, trusts nothing"
        } else {
            "trusted"
        };
        println!("{}  {state}", record.folder);
    }
    Ok(())
}

fn chosen_folder(folder: Option<String>) -> anyhow::Result<std::path::PathBuf> {
    Ok(match folder {
        Some(folder) => folder.into(),
        None => std::env::current_dir()?,
    })
}

/// `environments.json`, as far as the report needs it.
#[derive(Debug, Default, Deserialize)]
struct EnvironmentsFile {
    #[serde(default)]
    environments: Vec<EnvironmentInfo>,
}

pub fn migrate(dry_run: bool) -> anyhow::Result<()> {
    if !dry_run {
        bail!(
            "nothing is converted on disk yet: your saved rules are read as they are. Run \
             `imperium permissions migrate --dry-run` to see how they will convert"
        );
    }
    let paths = Paths::from_env()?;
    // The secret store is opened only when there is a trust record to check.
    let recorded = paths.data_dir().join(repository_trust::TRUST_FILE).exists();
    let secrets = recorded
        .then(|| imperium_config::AutoSecrets::open(&paths).ok())
        .flatten();
    let secrets = secrets.as_ref().map(|secrets| secrets as &dyn SecretStore);
    print!("{}", render(&paths, secrets)?);
    Ok(())
}

/// The report for the configuration under `paths`.
fn render(paths: &Paths, secrets: Option<&dyn SecretStore>) -> anyhow::Result<String> {
    let config = imperium_config::load(paths, None, std::env::vars())
        .context("could not read your configuration")?;
    let settings = config
        .settings()
        .context("your configuration is not valid")?;
    let isolation_tier_set = config
        .explain("isolation.tier")
        .and_then(|explained| explained.source)
        .is_some_and(|source| !matches!(source, Source::Default));
    let mut input = ReportInput {
        scopes: vec![ScopeInput {
            label: "your rules".to_string(),
            scope: Scope::User,
            legacy: settings.permissions.rules.clone(),
            needs_review: settings.permissions.needs_review.clone(),
            allow: settings.permissions.allow.clone(),
            ask: settings.permissions.ask.clone(),
            deny: settings.permissions.deny.clone(),
            additional_directories: settings.permissions.additional_directories.clone(),
        }],
        repositories: Vec::new(),
        isolation_tier_set,
    };
    for environment in stored_environments(paths)? {
        let label = if environment.name.trim().is_empty() {
            environment.id.clone()
        } else {
            environment.name.clone()
        };
        input.scopes.push(ScopeInput {
            label: format!("environment {label}"),
            scope: Scope::Environment,
            legacy: environment
                .permissions
                .rules
                .iter()
                .map(rule_from_wire)
                .collect(),
            // An environment's rules are still only in the older shape.
            needs_review: Vec::new(),
            allow: Vec::new(),
            ask: Vec::new(),
            deny: Vec::new(),
            additional_directories: Vec::new(),
        });
        // Only a local environment has files of its own to read.
        let Some(folder) = environment
            .folders
            .first()
            .filter(|_| !environment.runtime.is_remote())
        else {
            continue;
        };
        let applied =
            EnvironmentConfig::load(std::path::Path::new(folder), &environment.id).apply(&settings);
        let read = applied.repository_permissions;
        if read.is_empty() {
            continue;
        }
        // Trusted allow rules no longer await anything, so the report does not list them.
        let folder = std::path::Path::new(folder);
        let trusted = repository_trust::rules_hash(folder, &read.held_allow).is_some_and(|hash| {
            secrets.is_some_and(|secrets| {
                repository_trust::is_trusted(paths.data_dir(), secrets, folder, &hash)
            })
        });
        let rules = |list: &[imperium_config::RepositoryRule]| -> Vec<String> {
            list.iter().map(|rule| rule.rule.clone()).collect()
        };
        input.repositories.push(RepositoryInput {
            label,
            ask: rules(&read.ask),
            deny: rules(&read.deny),
            held_allow: if trusted {
                Vec::new()
            } else {
                rules(&read.held_allow)
            },
            ignored: read.ignored.clone(),
            malformed: read
                .malformed
                .iter()
                .map(|file| file.display().to_string())
                .collect(),
        });
    }
    Ok(build_report(&input).render())
}

/// The saved environments; a missing file is none, and one that cannot be read is an error.
pub(crate) fn stored_environments(paths: &Paths) -> anyhow::Result<Vec<EnvironmentInfo>> {
    let file = paths.data_dir().join("environments.json");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", file.display()));
        }
    };
    let parsed: EnvironmentsFile =
        serde_json::from_str(&text).with_context(|| format!("{} is not valid", file.display()))?;
    Ok(parsed.environments)
}

fn rule_from_wire(rule: &wire::PermissionRule) -> PermissionRule {
    PermissionRule {
        tool: rule.tool.clone(),
        pattern: rule.pattern.clone(),
        action: match rule.action {
            wire::RuleAction::Allow => RuleAction::Allow,
            wire::RuleAction::Ask => RuleAction::Ask,
            wire::RuleAction::Deny => RuleAction::Deny,
        },
    }
}
