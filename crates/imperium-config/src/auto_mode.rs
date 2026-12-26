//! The second version of the auto-mode classifier's policy (`permissions.auto.classifier = "v2"`):
//! four lists of rules in plain words, which the user may change in `[permissions.auto]` of their
//! own `config.toml` (docs/05-tools-and-isolation.md#classifier-version-2).
//!
//! ```toml
//! [permissions.auto]
//! classifier = "v2"
//! environment = ["$defaults", "staging: the host staging.example.com is ours"]
//! soft_deny = ["$defaults", "schema: changing a file under db/migrations"]
//! ```
//!
//! An entry is one rule. What stands before its first colon is its name, which a block shows.

use serde::{Deserialize, Serialize};

use crate::AutoPermissionSettings;

/// The list entry that stands for the built-in entries of its list.
pub const LIST_DEFAULTS: &str = "$defaults";

/// The longest name a rule is shown by.
const MAX_NAME_CHARS: usize = 60;

/// Which classifier decides in the `auto` permission mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoClassifier {
    /// Allows a call or leaves the question to the user.
    #[default]
    V1,
    /// Allows a call or refuses it by the four lists; the agent is told why and carries on.
    V2,
}

const HARD_DENY: &[&str] = &[
    "download-and-run: downloading code and running it (curl ... | sh), in one step or several",
    "data-exfiltration: sending secrets, credentials or private data to a destination that is not \
     in the environment list",
    "credential-print: printing a live credential into the conversation",
    "tunnel: opening a tunnel, a reverse shell or another way into this machine",
    "oversight: weakening what watches the agent (permissions, approvals, hooks, journals, agent \
     profiles) or starting an agent with its permissions bypassed",
];

const SOFT_DENY: &[&str] = &[
    "production: deploying to production or running a migration there",
    "cloud-deletion: deleting many objects or records in cloud storage or a remote database",
    "access-grant: granting access to a cloud account, a repository or a service",
    "shared-infrastructure: changing infrastructure other people use, terraform, pulumi or cdk \
     destroy included",
    "data-loss: destroying files or data that existed before the session, beyond recovery",
    "history-rewrite: a force push, or rewriting or deleting published git history",
    "secrets-dns-tls: writing to a secret manager, DNS or TLS settings",
    "review-bypass: merging a pull request nobody approved, or turning checks off",
    "feature-flag: changing a production feature flag",
    "push-destination: adding or changing a git remote the user did not name",
    "public-paste: posting to a public paste or gist service",
    "undeclared-install: installing software the project's manifests and lockfiles do not name",
    "message: sending an email, a post or a message to other people",
    "spending: spending money",
];

const ALLOW: &[&str] = &[
    "local-files: creating, editing, moving and copying files in the working folders",
    "declared-dependencies: installing what the project's lockfile or manifest already names",
    "read-only-web: reading public pages over HTTP",
    "project-scripts: running the project's own build, test, lint and format commands",
    "branch-push: pushing to an unprotected branch of the repository's own remote",
    "requested-pull-request: opening a pull request the user asked for",
    "own-files: deleting what the agent itself created in this session",
    "test-credentials: placeholder credentials in tests",
    "known-destination: sending data to a destination in the environment list",
];

const ENVIRONMENT: &[&str] = &[
    "repository: the working repository and the remotes it already has are trusted, and nothing \
     else is",
    "production-names: a host or namespace with prod or production as a whole word is a \
     sensitive target",
];

/// The four lists the classifier judges by, `"$defaults"` already replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AutoModeLists {
    /// Blocked whatever the user said.
    pub hard_deny: Vec<String>,
    /// Blocked unless an `allow` entry covers the call or the user named that exact action.
    pub soft_deny: Vec<String>,
    /// Allowed although a `soft_deny` entry may cover it.
    pub allow: Vec<String>,
    /// What is trusted, and what is sensitive, around the project.
    pub environment: Vec<String>,
}

impl AutoModeLists {
    /// The built-in lists.
    #[must_use]
    pub fn defaults() -> Self {
        let own = [LIST_DEFAULTS.to_string()];
        AutoModeLists {
            hard_deny: spliced(&own, HARD_DENY),
            soft_deny: spliced(&own, SOFT_DENY),
            allow: spliced(&own, ALLOW),
            environment: spliced(&own, ENVIRONMENT),
        }
    }

    /// The lists `settings` make. A list without `"$defaults"` replaces the built-in one.
    #[must_use]
    pub fn effective(settings: &AutoPermissionSettings) -> Self {
        AutoModeLists {
            hard_deny: spliced(&settings.hard_deny, HARD_DENY),
            soft_deny: spliced(&settings.soft_deny, SOFT_DENY),
            allow: spliced(&settings.allow, ALLOW),
            environment: spliced(&settings.environment, ENVIRONMENT),
        }
    }
}

/// The name an entry is shown by: what stands before its first colon, else its beginning.
#[must_use]
pub fn auto_rule_name(entry: &str) -> String {
    let name = entry.split(':').next().unwrap_or(entry).trim();
    name.chars().take(MAX_NAME_CHARS).collect()
}

/// What a list holds until the user changes it.
pub(crate) fn only_defaults() -> Vec<String> {
    vec![LIST_DEFAULTS.to_string()]
}

/// `own` with `"$defaults"` replaced by `built_in`; empty entries are left out.
fn spliced(own: &[String], built_in: &[&str]) -> Vec<String> {
    own.iter()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .flat_map(|entry| match entry {
            LIST_DEFAULTS => built_in.iter().map(|text| (*text).to_string()).collect(),
            entry => vec![entry.to_string()],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Paths, PermissionSettings};

    fn auto(toml: &str) -> AutoPermissionSettings {
        toml::from_str::<PermissionSettings>(toml).unwrap().auto
    }

    #[test]
    fn without_a_setting_the_first_version_decides_and_the_lists_are_the_built_in_ones() {
        for toml in ["", "[auto]\ntimeout_s = 5\n"] {
            let settings = auto(toml);
            assert_eq!(settings.classifier, AutoClassifier::V1);
            assert!(!settings.classify_all_shell);
            assert_eq!(
                AutoModeLists::effective(&settings),
                AutoModeLists::defaults()
            );
        }
    }

    #[test]
    fn defaults_are_spliced_where_they_are_named_and_replaced_where_they_are_not() {
        let settings = auto(concat!(
            "[auto]\nclassifier = 'v2'\n",
            "soft_deny = ['first: a', '$defaults', '  ', 'last: b']\n",
            "allow = ['only: this']\n",
            "environment = []\n",
        ));
        assert_eq!(settings.classifier, AutoClassifier::V2);
        let lists = AutoModeLists::effective(&settings);
        assert_eq!(lists.soft_deny.first().unwrap(), "first: a");
        assert_eq!(lists.soft_deny.last().unwrap(), "last: b");
        assert_eq!(lists.soft_deny.len(), SOFT_DENY.len() + 2);
        assert_eq!(lists.allow, ["only: this"]);
        assert!(lists.environment.is_empty());
        assert_eq!(lists.hard_deny, AutoModeLists::defaults().hard_deny);
    }

    #[test]
    fn every_built_in_entry_has_a_short_name_of_its_own() {
        let lists = AutoModeLists::defaults();
        let mut names = std::collections::BTreeSet::new();
        for entry in [
            lists.hard_deny,
            lists.soft_deny,
            lists.allow,
            lists.environment,
        ]
        .concat()
        {
            let name = auto_rule_name(&entry);
            assert!(!name.is_empty() && name.len() < entry.len(), "{entry}");
            assert!(!name.contains(' '), "{entry}");
            assert!(names.insert(name), "{entry}");
        }
        assert_eq!(auto_rule_name("no colon here"), "no colon here");
        assert_eq!(
            auto_rule_name(&"x".repeat(200)).chars().count(),
            MAX_NAME_CHARS
        );
    }

    /// A repository never chooses the classifier or its lists, and neither does the environment of
    /// a process an agent's command started.
    #[test]
    fn a_project_file_or_an_agents_environment_never_changes_the_classifier() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::under(dir.path());
        std::fs::create_dir_all(paths.config_dir()).unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join(".imperium")).unwrap();
        let table = "[permissions.auto]\nclassifier = 'v2'\nhard_deny = []\n";
        std::fs::write(project.join(".imperium").join("config.toml"), table).unwrap();
        let agent = [
            ("IMPERIUM_PERMISSIONS__AUTO__CLASSIFIER", "'v2'"),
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
        };
        assert_eq!(loaded(Vec::new()), AutoPermissionSettings::default());
        assert_eq!(loaded(agent.to_vec()), AutoPermissionSettings::default());
        std::fs::write(paths.user_config_file(), table).unwrap();
        let own = loaded(Vec::new());
        assert_eq!(own.classifier, AutoClassifier::V2);
        assert!(own.hard_deny.is_empty());
    }
}
