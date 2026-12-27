//! The team's extension lock list (`extensions.toml`) and environment templates
//! (`environments.toml`).
//!
//! Both are someone else's content. Every new entry waits as a proposal; accepting an extension
//! installs it downloaded and withheld, and accepting a template lets the user bind it to folders
//! of this machine. No path, host or mount is read from the repository.

use std::collections::{BTreeMap, BTreeSet};

use imperium_api::RuleAction;
use imperium_protocol::methods::{
    EnvironmentCreateParams, EnvironmentRuntime, EnvironmentUpdateParams, ProposalKind,
};
use imperium_protocol::permissions::{PermissionRule, PermissionSet};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::extension_install::{ExtensionKind, InstallRequest, Source};
use crate::state::DaemonState;
use crate::team::TeamFile;

const EXTENSIONS: &str = "extensions";
const ENVIRONMENTS: &str = "environments";

/// A template the user accepted, as the value last applied, and what was made from it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct ApprovedTemplate {
    pub name: String,
    /// The template as JSON text.
    pub value: String,
    #[serde(default)]
    pub environments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Extension {
    kind: String,
    url: String,
    commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subdir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Runtime {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<String>,
}

fn local() -> Runtime {
    Runtime {
        kind: "local".into(),
        image: None,
    }
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Template {
    name: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default = "local")]
    runtime: Runtime,
    #[serde(default = "yes")]
    worktrees: bool,
    #[serde(default)]
    pet: Option<String>,
    #[serde(default)]
    slots: Vec<String>,
    #[serde(default)]
    rules: Vec<PermissionRule>,
}

/// The entries of the array `key`; each one that cannot be read is left out.
fn entries<T: serde::de::DeserializeOwned>(text: &str, key: &str) -> Vec<T> {
    let Ok(table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    let Some(rows) = table.get(key).and_then(toml::Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| row.clone().try_into().ok())
        .collect()
}

/// The lock list's usable entries: a known kind, an allowed URL and a full commit.
fn extensions(text: &str) -> Vec<Extension> {
    entries::<Extension>(text, "extension")
        .into_iter()
        .filter(|entry| {
            ExtensionKind::parse(&entry.kind).is_ok()
                && crate::team::check_url(&entry.url).is_ok()
                && entry.commit.len() == 40
                && entry.commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
        .collect()
}

fn templates(text: &str) -> Vec<Template> {
    entries::<Template>(text, "template")
        .into_iter()
        .filter(|template| {
            let image = template.runtime.image.as_deref();
            let runtime = match template.runtime.kind.as_str() {
                "local" => image.is_none(),
                "docker" => image.is_some_and(|image| {
                    !image.is_empty()
                        && !image.starts_with('-')
                        && !image.contains(|c: char| c.is_whitespace() || c.is_control())
                }),
                _ => false,
            };
            runtime
                && !template.name.trim().is_empty()
                && !template.name.chars().any(char::is_control)
        })
        .collect()
}

/// The host a URL names (`file://` names this machine).
fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    if url.starts_with("file://") {
        return "this computer".into();
    }
    let authority = rest.split('/').next().unwrap_or_default();
    let authority = authority.rsplit('@').next().unwrap_or_default();
    authority.split(':').next().unwrap_or_default().to_string()
}

fn rules_of(rules: &[PermissionRule], allow: bool) -> impl Iterator<Item = &PermissionRule> {
    rules
        .iter()
        .filter(move |rule| (rule.action == RuleAction::Allow) == allow)
}

/// Whether going from `old` to `new` can only take rights away.
fn narrows(old: &Template, new: &Template) -> bool {
    old.runtime == new.runtime
        && (new.worktrees || !old.worktrees)
        && rules_of(&new.rules, true).all(|rule| old.rules.contains(rule))
        && rules_of(&old.rules, false).all(|rule| new.rules.contains(rule))
}

/// Proposes what the repository holds that the user has not decided, and applies the narrowing
/// changes of templates already in use. Called after the settings proposals were recorded.
pub(crate) fn refresh(state: &DaemonState, source: &str, team: &TeamFile) -> Result<(), String> {
    for entry in extensions(&team.extensions) {
        let id = format!(
            "{}:{}:{}",
            entry.kind,
            entry.url,
            entry.subdir.as_deref().unwrap_or_default()
        );
        let from = host(&entry.url);
        crate::sync::propose_team(
            state,
            source,
            ProposalKind::Extension,
            (EXTENSIONS, &id),
            None,
            json!(entry),
            Some(format!("installs from {from}")),
        )?;
    }
    for template in templates(&team.environments) {
        let approved = team
            .templates
            .iter()
            .find(|approved| approved.name == template.name);
        let old: Option<Template> =
            approved.and_then(|approved| serde_json::from_str(&approved.value).ok());
        if old.as_ref() == Some(&template) {
            continue;
        }
        if let (Some(approved), Some(old)) = (approved, &old)
            && narrows(old, &template)
        {
            apply(state, &approved.environments, old, &template)?;
            approve(state, &template)?;
            continue;
        }
        crate::sync::propose_team(
            state,
            source,
            ProposalKind::Template,
            (ENVIRONMENTS, &template.name),
            old.map(|old| json!(old)),
            json!(template),
            None,
        )?;
    }
    Ok(())
}

/// Records `template` as the accepted value of its name.
fn approve(state: &DaemonState, template: &Template) -> Result<(), String> {
    let value = json!(template).to_string();
    crate::team::update_file(state, |team| {
        match team
            .templates
            .iter_mut()
            .find(|approved| approved.name == template.name)
        {
            Some(approved) => approved.value = value,
            None => team.templates.push(ApprovedTemplate {
                name: template.name.clone(),
                value,
                environments: Vec::new(),
            }),
        }
    })
}

/// Changes the environments made from a template. Only what the template changed is touched, so
/// the user's own rules and grants stay. A deleted environment is passed over.
fn apply(
    state: &DaemonState,
    environments: &[String],
    old: &Template,
    new: &Template,
) -> Result<(), String> {
    for id in environments {
        let Some(found) = state.environments().get(id) else {
            continue;
        };
        let mut rules: Vec<PermissionRule> = found
            .permissions
            .rules
            .iter()
            .filter(|rule| !old.rules.contains(rule) || new.rules.contains(rule))
            .cloned()
            .collect();
        for rule in &new.rules {
            if !old.rules.contains(rule) && !rules.contains(rule) {
                rules.push(rule.clone());
            }
        }
        let permissions = (rules != found.permissions.rules).then(|| PermissionSet {
            grants: found.permissions.grants.clone(),
            rules,
        });
        state
            .environments()
            .update(EnvironmentUpdateParams {
                id: id.clone(),
                icon: (old.icon != new.icon).then(|| new.icon.clone().unwrap_or_default()),
                color: (old.color != new.color).then(|| new.color.clone().unwrap_or_default()),
                pet: (old.pet != new.pet).then(|| new.pet.clone().unwrap_or_default()),
                runtime: (old.runtime != new.runtime).then(|| runtime(new)),
                project_worktrees: (old.worktrees != new.worktrees).then_some(new.worktrees),
                permissions,
                ..EnvironmentUpdateParams::default()
            })
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn runtime(template: &Template) -> EnvironmentRuntime {
    match &template.runtime.image {
        Some(image) => EnvironmentRuntime::Docker {
            image: image.clone(),
            container: None,
        },
        None => EnvironmentRuntime::Local,
    }
}

/// Accepts an extension proposal: installs exactly the listed commit, downloaded and withheld.
async fn install(state: &DaemonState, team: &str, entry: Extension) -> Result<(), String> {
    let request = InstallRequest {
        kind: ExtensionKind::parse(&entry.kind)?,
        source: Source::Git(entry.url),
        revision: Some(entry.commit),
        subdir: entry.subdir,
        session_id: None,
    };
    crate::config_changes::install_for_team(state, request, team)
        .await
        .map_err(|error| format!("the team's extension was not installed: {error}"))
}

/// Accepts the team proposal `id` of kind `kind`, if the repository still holds `after`.
pub(crate) async fn accept(state: &DaemonState, id: &str) -> Result<(), String> {
    let proposal = crate::sync::pending_team(state, id)?;
    let stale = || "the team's repository changed since; pull and look again".to_string();
    let team = crate::team::read(&crate::team::folders(state))?.ok_or_else(stale)?;
    if proposal.source != crate::team::source_of(&team) {
        return Err(stale());
    }
    let after = proposal.after.clone().ok_or_else(stale)?;
    match proposal.kind {
        ProposalKind::Extension => {
            let entry = extensions(&team.extensions)
                .into_iter()
                .find(|entry| json!(entry) == after)
                .ok_or_else(stale)?;
            install(state, &team.name, entry).await?;
        }
        ProposalKind::Template => {
            let template = templates(&team.environments)
                .into_iter()
                .find(|template| json!(template) == after)
                .ok_or_else(stale)?;
            let approved = team
                .templates
                .iter()
                .find(|approved| approved.name == template.name);
            if let Some(approved) = approved
                && let Ok(old) = serde_json::from_str::<Template>(&approved.value)
            {
                apply(state, &approved.environments, &old, &template)?;
            }
            approve(state, &template)?;
        }
        ProposalKind::Setting => return Err("that is a setting".into()),
    }
    crate::sync::settle_accepted(state, id)
}

/// `team.bind`: makes an environment from an accepted template with the user's own folders.
pub(crate) fn bind(
    state: &DaemonState,
    name: &str,
    folders: &BTreeMap<String, String>,
) -> Result<String, String> {
    let team = crate::team::read(&crate::team::folders(state))?.ok_or("not in a team")?;
    let template = templates(&team.environments)
        .into_iter()
        .find(|template| template.name == name)
        .ok_or("the team has no usable template of that name")?;
    let accepted = team.templates.iter().any(|approved| {
        approved.name == name
            && serde_json::from_str::<Template>(&approved.value).is_ok_and(|old| old == template)
    });
    if !accepted {
        return Err("accept the template's proposal first".into());
    }
    let slots: BTreeSet<&String> = template.slots.iter().collect();
    if slots != folders.keys().collect() {
        return Err(format!(
            "give a folder for each of these and no other: {}",
            template.slots.join(", ")
        ));
    }
    let environment = state
        .environments()
        .create(EnvironmentCreateParams {
            name: template.name.clone(),
            icon: template.icon.clone(),
            color: template.color.clone(),
            folders: template
                .slots
                .iter()
                .filter_map(|slot| folders.get(slot).cloned())
                .collect(),
            runtime: Some(runtime(&template)),
            pet: template.pet.clone(),
            permissions: Some(PermissionSet {
                grants: Vec::new(),
                rules: template.rules.clone(),
            }),
            project_worktrees: Some(template.worktrees),
            ..EnvironmentCreateParams::default()
        })
        .map_err(|error| error.to_string())?;
    crate::team::update_file(state, |team| {
        if let Some(approved) = team
            .templates
            .iter_mut()
            .find(|approved| approved.name == name)
        {
            approved.environments.push(environment.id.clone());
        }
    })?;
    Ok(environment.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789012345678901234567890123456789";

    #[test]
    fn a_moving_ref_or_a_strange_url_is_refused_and_the_host_is_named() {
        let row = |url: &str, commit: &str| {
            format!("[[extension]]\nkind = \"plugin\"\nurl = \"{url}\"\ncommit = \"{commit}\"\n")
        };
        let good = row("https://example.com/a.git", COMMIT);
        assert_eq!(extensions(&good).len(), 1);
        assert_eq!(host("https://user@example.com:8/a.git"), "example.com");
        assert_eq!(host("git@example.org:a/b"), "example.org");
        for bad in [
            row("https://example.com/a.git", "main"),
            row("https://example.com/a.git", &COMMIT[..12]),
            row("http://example.com/a.git", COMMIT),
            row("ext::sh -c x", COMMIT),
        ] {
            assert!(extensions(&bad).is_empty(), "{bad}");
        }
    }

    #[test]
    fn no_path_or_host_is_read_from_a_template() {
        let text = "[[template]]\nname = \"a\"\nfolders = [\"/etc\"]\nslots = [\"code\"]\n\
                    runtime = { kind = \"docker\", image = \"rust:1\", container = \"x\" }\n\
                    [[template]]\nname = \"b\"\nruntime = { kind = \"ssh\", host = \"h\" }\n";
        let found = templates(text);
        assert_eq!(found.len(), 1);
        let shown = json!(found[0]).to_string();
        assert!(
            !shown.contains("/etc") && !shown.contains("container"),
            "{shown}"
        );
    }

    #[test]
    fn only_changes_that_take_rights_away_apply_by_themselves() {
        let rule = |action| PermissionRule {
            tool: "bash".into(),
            pattern: String::new(),
            action,
        };
        let base = templates("[[template]]\nname = \"a\"\n").remove(0);
        let with = |rules: Vec<PermissionRule>| Template {
            rules,
            ..base.clone()
        };
        let none = with(Vec::new());
        let allow = with(vec![rule(RuleAction::Allow)]);
        let deny = with(vec![rule(RuleAction::Deny)]);
        let ask = with(vec![rule(RuleAction::Ask)]);
        assert!(narrows(&none, &deny) && narrows(&allow, &none));
        assert!(!narrows(&none, &allow) && !narrows(&deny, &none) && !narrows(&deny, &ask));
        let image = Template {
            runtime: Runtime {
                kind: "docker".into(),
                image: Some("other".into()),
            },
            ..base.clone()
        };
        assert!(!narrows(&base, &image));
    }
}
