//! The documentation and the settings registry agree about the `github.` settings: every
//! `github.autofix.*`, `github.automerge.*` and `github.session_gh` key the docs name exists in
//! the registry, and every `github.` key in the registry is documented in the configuration
//! reference (`docs/10-configuration.md`).

use std::collections::BTreeSet;
use std::path::PathBuf;

use imperium_config::SETTINGS;

fn docs_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(docs_dir().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// Every back-quoted `github.` setting name in the top-level docs: `github.autofix.<key>`,
/// `github.automerge.<key>` and `github.session_gh`. (`github.watch` is a list of tables, not a
/// key, and the `github.pr.*`, `github.check.*` and similar names are hook events.)
fn named_in_docs() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let entries = std::fs::read_dir(docs_dir()).unwrap();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "md") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        for piece in text.split('`').skip(1).step_by(2) {
            let name = piece.trim();
            let setting = name.starts_with("github.autofix.")
                || name.starts_with("github.automerge.")
                || name == "github.session_gh";
            let plain = name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_'));
            if setting && plain {
                found.insert(name.to_string());
            }
        }
    }
    found
}

#[test]
fn every_github_setting_the_docs_name_is_in_the_registry() {
    let registry: BTreeSet<&str> = SETTINGS.iter().map(|def| def.key).collect();
    let named = named_in_docs();
    assert!(named.len() >= 10, "found only {named:?}");
    let unknown: Vec<&String> = named
        .iter()
        .filter(|name| !registry.contains(name.as_str()))
        .collect();
    assert!(
        unknown.is_empty(),
        "named in the docs, not in the registry: {unknown:?}"
    );
}

#[test]
fn every_github_key_in_the_registry_is_documented() {
    let reference = read("10-configuration.md");
    let documented: BTreeSet<&str> = reference
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::trim)
        .collect();
    let missing: Vec<&str> = SETTINGS
        .iter()
        .map(|def| def.key)
        .filter(|key| key.starts_with("github."))
        .filter(|key| !documented.contains(key))
        .collect();
    assert!(
        missing.is_empty(),
        "in the registry, not in docs/10-configuration.md: {missing:?}"
    );
}
