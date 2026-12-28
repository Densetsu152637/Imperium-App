//! What the shipped profiles declare about themselves, read from their source: the version that
//! marks the current package (a session pinned to an older one falls back to the native loop), no
//! tool of their own, the obligations they state (only Apparitor and Emperor have any), no Lite
//! dialect, which of them have a turn entry, and which items of Emperor opt out of a check.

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
    // The files are read in the folder's order, which is not fixed.
    stated.sort_unstable();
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

#[test]
fn emperor_states_its_dispatch_and_git_probe_obligations() {
    check(
        "emperor",
        true,
        &[
            "obligation before(run_command(command: command)) requires git_probe(command)",
            "obligation before(tools.dispatch(call: c)) requires dispatchable(c, plan_changing)",
        ],
    );
    let files = code("emperor");
    for invariant in [
        "@invariant fn dispatchable(c: ToolCall, plan_changing: Bool) -> Bool {",
        "@invariant fn git_probe(command: Untrusted<Str>) -> Bool {",
    ] {
        assert!(files.iter().any(|f| f.contains(invariant)), "{invariant}");
    }
}

/// The items of a package that carry `attribute` on the lines before their declaration.
fn marked(package: &str, attribute: &str) -> Vec<String> {
    let mut out = Vec::new();
    for file in code(package) {
        let mut has = false;
        for line in file.lines() {
            has |= line.starts_with('@') && line.contains(attribute);
            let declaration = line.strip_prefix("pub ").unwrap_or(line);
            let name = ["fn ", "harness "]
                .iter()
                .find_map(|kind| declaration.strip_prefix(kind));
            if let Some(name) = name {
                if has {
                    out.push(name.split('(').next().unwrap_or(name).to_string());
                }
                has = false;
            }
        }
    }
    out.sort_unstable();
    out
}

#[test]
fn emperor_opts_out_of_its_checks_only_where_the_audit_lists() {
    // The package's own reviews and the host's change list are no dispatch of a model's call.
    let own = [
        "ground_answer",
        "improve_plan",
        "read_changes",
        "review_diff",
        "review_plan",
        "review_report",
    ];
    assert_eq!(marked("emperor", "@exempt(dispatchable)"), own);
    let mut probes = own.to_vec();
    // The plan's own check commands, and the model's own calls.
    probes.extend(["run_checks", "turn"]);
    probes.sort_unstable();
    assert_eq!(marked("emperor", "@exempt(git_probe)"), probes);
    assert_eq!(
        marked("emperor", "obligation_guard"),
        ["after_probe", "turn"]
    );
    let exemptions: usize = code("emperor")
        .iter()
        .map(|f| f.matches("@exempt(").count())
        .sum();
    assert_eq!(exemptions, 2 * own.len() + 2, "no other opt-out");
}
