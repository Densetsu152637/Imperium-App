//! The packages Imperium declares for `meta.harness` when it prepares a turn (Ratio chapter 06,
//! `meta`): the newest version of each package the session's model wrote, and the packages the
//! user's `[harness.settings]` name (`critic = "user:consul.critic"`).
//!
//! **Trust.** Nothing is loaded at run time: a package written in a turn can be loaded from the
//! next one. Ratio types the results of an authored or project harness untrusted. Its frame, and
//! every frame under it, is contained here: no tool, no memory, conversation or setting of the
//! session, no question to the user, the root's model only and the budget of a contained run.
//! Such a harness never runs at the caller's authority through `meta.harness`, so no approval
//! widens it.
//!
//! **Replay.** A turn keeps the versions it declared, and a resumed turn declares those again, so
//! it never loads a newer one.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use ::ratio::{Loaded, Loader, QualifiedName, Registry, StdRegistry};

use super::{AuthoredStore, Program};

/// The registry a program's declared packages are loaded from.
#[derive(Clone)]
pub struct Declarable(Arc<dyn Registry + Send + Sync>);

impl Declarable {
    pub fn new(registry: impl Registry + Send + Sync + 'static) -> Declarable {
        Declarable(Arc::new(registry))
    }
}

impl std::fmt::Debug for Declarable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Declarable")
    }
}

/// What a turn's program declares.
#[derive(Debug, Default)]
pub(crate) struct Declaration {
    /// The qualified names, as `meta.harness` answers them.
    pub(crate) names: Vec<String>,
    /// Those whose frames are contained (every `authored:` package is, when any is declared).
    pub(crate) contained: HashSet<String>,
    /// The most model calls and tokens the turn's contained frames may spend together.
    pub(crate) budget: (u64, u64),
}

/// What declaring needs of a session that writes and runs harnesses (`ratio.authored`).
pub(crate) struct Authoring<'a> {
    pub(crate) store: &'a AuthoredStore,
    /// The turn's model may run a contained harness (its provider runs no tool of its own).
    pub(crate) model_ok: Result<(), String>,
}

/// The package a setting names (`user:consul.critic` names `user:consul`).
fn named(setting: &str) -> Option<&str> {
    let (source, rest) = setting.split_once(':')?;
    if !matches!(source, "user" | "plugin" | "project") {
        return None;
    }
    let package = rest.split('.').next().filter(|p| !p.is_empty())?;
    setting.get(..source.len() + 1 + package.len())
}

/// `program` prepared with the packages this turn declares, when it loads any by name; and
/// what was left out.
pub(crate) fn declare(
    program: &Program,
    settings: &BTreeMap<String, BTreeMap<String, String>>,
    authoring: Option<Authoring<'_>>,
    turn: i64,
    resumed: bool,
) -> (Option<(Program, Declaration)>, Vec<String>) {
    let mut notices = Vec::new();
    if !program.effects.contains("meta.harness") || program.overlay.is_some() {
        return (None, notices);
    }
    let containment = match &authoring {
        Some(a) => match &a.model_ok {
            Ok(()) => Some(a.store),
            Err(why) => {
                notices.push(format!("no harness is declared for meta.harness: {why}"));
                None
            }
        },
        None => None,
    };

    let mut found: Vec<(String, Loaded)> = Vec::new();
    let named_in_settings: std::collections::BTreeSet<&str> = settings
        .values()
        .flat_map(BTreeMap::values)
        .filter_map(|value| named(value.trim()))
        .collect();
    for name in named_in_settings {
        // A plugin's or a project's harness runs contained, which needs `ratio.authored`.
        if !name.starts_with("user:") && containment.is_none() {
            continue;
        }
        let (Some(registry), Ok(qualified)) = (&program.registry, QualifiedName::parse(name))
        else {
            continue;
        };
        // An unapproved plugin and an untrusted project have no packages in the registry.
        let loaded = Loader::new(&*registry.0, &StdRegistry::embedded()).load(&qualified);
        if loaded.is_clean() {
            found.push((name.to_owned(), loaded));
        } else {
            notices.push(format!("`{name}` is not declared: it does not load"));
        }
    }
    if let Some(store) = containment {
        match store.declarable(turn, resumed) {
            Ok(authored) => found.extend(authored),
            Err(why) => notices.push(why),
        }
    }

    let mut accepted: Vec<(String, Loaded)> = Vec::new();
    let mut prepared = None;
    for (name, loaded) in found {
        let packages: Vec<&Loaded> = accepted
            .iter()
            .map(|(_, l)| l)
            .chain(std::iter::once(&loaded))
            .collect();
        match ::ratio::prepare_with_host_packages(
            &program.loaded,
            &packages,
            ::ratio::names::Limits::default(),
        ) {
            Ok(made) => {
                prepared = Some(made);
                accepted.push((name, loaded));
            }
            Err(why) => {
                let why: String = format!("{why:?}").chars().take(200).collect();
                notices.push(format!("`{name}` is not declared: {why}"));
            }
        }
    }
    let Some(prepared) = prepared else {
        return (None, notices);
    };

    let own = |name: &str| {
        program
            .loaded
            .modules
            .iter()
            .any(|m| m.package.to_string() == name)
    };
    let names: Vec<String> = accepted.into_iter().map(|(name, _)| name).collect();
    let contained = names
        .iter()
        .filter(|name| !name.starts_with("user:") && !own(name))
        .cloned()
        .collect();
    let budget = containment.map_or((0, 0), |store| {
        let budget = &store.config.budget;
        (budget.model_calls, budget.tokens)
    });
    let mut declared = program.clone();
    declared.prepared = prepared;
    let declaration = Declaration {
        names,
        contained,
        budget,
    };
    (Some((declared, declaration)), notices)
}

/// The declared package and harness `name` means, if any: the longest declared package the name
/// starts with, a bare name being `std` then `user`.
pub(super) fn lookup(declared: &[String], name: &str) -> Option<(String, String)> {
    let qualified = if name.contains(':') {
        vec![name.to_owned()]
    } else {
        vec![format!("std:{name}"), format!("user:{name}")]
    };
    qualified.iter().find_map(|wanted| {
        declared
            .iter()
            .filter_map(|package| {
                let rest = wanted.strip_prefix(package.as_str())?;
                let harness = if rest.is_empty() {
                    package.rsplit([':', '/']).next()?
                } else {
                    rest.strip_prefix('.')?
                };
                Some((package.clone(), harness.to_owned()))
            })
            .max_by_key(|(package, _)| package.len())
    })
}

#[cfg(test)]
mod tests {
    use super::{lookup, named};

    #[test]
    fn a_setting_names_a_package_of_a_loadable_source_only() {
        assert_eq!(named("user:consul.critic"), Some("user:consul"));
        assert_eq!(named("plugin:acme/tools.judge"), Some("plugin:acme/tools"));
        for other in ["std:consul.consul", "authored:session/x", "consul", "user:"] {
            assert_eq!(named(other), None, "{other}");
        }
    }

    #[test]
    fn a_name_is_looked_up_among_the_declared_packages_only() {
        let declared = vec!["user:consul".to_owned(), "authored:session/vote".to_owned()];
        let found = |name: &str| lookup(&declared, name);
        assert_eq!(
            found("consul.critic"),
            Some(("user:consul".into(), "critic".into()))
        );
        assert_eq!(
            found("authored:session/vote"),
            Some(("authored:session/vote".into(), "vote".into()))
        );
        assert_eq!(found("authored:session/other.vote"), None);
        assert_eq!(found("user:consulting.critic"), None);
        assert_eq!(found("plugin:acme/tools.judge"), None);
    }
}
