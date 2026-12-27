//! What the shipped profiles declare about themselves, read from their source: the version that
//! marks the current package (a session pinned to an older one falls back to the native loop), no
//! tool of their own, the obligations they state (only Apparitor has one), no Lite dialect, and
//! which of them have a turn entry.

use std::path::PathBuf;

/// The package's `.ratio` sources, comment lines left out.
fn code(package: &str) -> Vec<String> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(package);
    let mut files = Vec::new();
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "ratio") {
            let text = std::fs::read_to_string(&path).unwrap();
            let lines = text
                .lines()
                .map(str::trim_start)
                .filter(|l| !l.starts_with("//"));
            files.push(lines.collect::<Vec<_>>().join("\n"));
        }
    }
    assert!(!files.is_empty(), "{package}: no sources");
    files
}

fn check(package: &str, turn_entry: bool, obligations: &[&str]) {
    let files = code(package);
    assert!(
        files.iter().any(|f| f.contains("version: \"0.2.0\"")),
        "{package}: version"
    );
    let mut stated = Vec::new();
    for line in files.iter().flat_map(|f| f.lines()) {
        let declaration = line.strip_prefix("pub ").unwrap_or(line);
        assert!(!line.starts_with("dialect:"), "{package}: {line}");
        assert!(!declaration.starts_with("tool "), "{package}: {line}");
        if declaration.starts_with("obligation ") {
            stated.push(declaration);
        }
    }
    assert_eq!(stated, obligations, "{package}: obligations");
    if !obligations.is_empty() {
        let canary = format!("canary: \"{package}\"");
        assert!(files.iter().any(|f| f.contains(&canary)), "{package}: canary");
    }
    let has_turn = files
        .iter()
        .any(|f| f.lines().any(|l| l.starts_with("@turn")));
    assert_eq!(has_turn, turn_entry, "{package}: turn entry");
}

#[test]
fn aedile_is_a_subagent_with_no_declarations_of_its_own() {
    check("aedile", false, &[]);
}

#[test]
fn apparitor_states_its_allow_list_obligation() {
    check(
        "apparitor",
        false,
        &["obligation before(tools.dispatch(call: c)) requires may_run(c, o.tools)"],
    );
}

#[test]
fn quaestor_declares_nothing_of_its_own() {
    check("quaestor", false, &[]);
}

#[test]
fn consul_keeps_its_turn_entry_and_declares_nothing_of_its_own() {
    check("consul", true, &[]);
}
