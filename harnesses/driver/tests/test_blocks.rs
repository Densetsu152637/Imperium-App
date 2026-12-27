//! Runs every harness package's `test` blocks through Ratio's test runner (`ratio::test::run`,
//! what `ratio test` runs), with all the packages loaded together so that Emperor can import
//! Consul. The CLI's `ratio test <package>` loads one package alone, so it cannot run Emperor's
//! tests; this does.

use std::path::Path;

use ratio::test::{TestFiles, TestOptions, TestOutcome};

fn add_dir(reg: &mut ratio::MemoryRegistry, pkg: &ratio::PackageId, dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().is_some_and(|x| x == "ratio") {
            let name = p.file_name().unwrap().to_str().unwrap().to_string();
            let rel = ratio::RelPath::parse(&name).unwrap();
            if name == "main.ratio" {
                reg.set_entry(pkg, rel.clone());
            }
            reg.add_file(pkg, rel, std::fs::read(&p).unwrap());
        }
    }
}

fn package(name: &str) -> ratio::PackageId {
    ratio::PackageId::new(
        ratio::Source::User,
        ratio::names::PackageName::parse(name).unwrap(),
    )
}

const AMBIGUOUS: &str = "several different scripted replies match a call in the concurrent branch";
/// Also tried: `turn({ message: QUESTION, payloads: [], attachments: [], index: 0, resumed: false })`
/// does not check (C0004): `Turn.message` is a `UserText`, which a `Str` literal cannot be.
const NO_TURN: &str = "this frame's `sees` lacks `turn`";
/// The testing host has no conversations: it answers no `context.*` operation.
const NO_CONTEXT: &str = "no scripted answer for `context.new`";
const TOOL_CALLS: &str = "a scripted reply's `tool_calls` cannot be answered yet: the testing host does not script tool calls";

/// What the test runner cannot do under Ratio v0.7.0 (it also gives a test no `turn`, so a test that
/// calls `session.turn()` is refused: the closed-book turn tests wait for that), as (package, test, the host's message). The
/// testing host answers `tools.has` now, but it cannot tell apart the scripted replies of Consul's
/// concurrent model-pass methods without a `when` on each (the scripted-host tests in `consul.rs`
/// cover those behaviours), and it does not script tool calls (`HOST_API_VERSION` 5 carries them
/// but `ratio test` has no way to script one), so a test that scripts one is refused. Every other
/// failure is real, and a listed test that passes or fails otherwise fails the run, so this table
/// shrinks as Ratio does.
const SKIPPED: [(&str, &str, &str); 14] = [
    (
        "consul",
        "a clean plan is accepted with no findings and no failed method",
        AMBIGUOUS,
    ),
    (
        "consul",
        "a planted defect found by one method reaches the critique",
        AMBIGUOUS,
    ),
    (
        "consul",
        "a citation the model invents is dropped from its finding",
        AMBIGUOUS,
    ),
    (
        "consul",
        "the persona slot reaches every model-pass method's prompt",
        AMBIGUOUS,
    ),
    (
        "consul",
        "a delta review keeps standing findings and never reuses a resolved id",
        AMBIGUOUS,
    ),
    (
        "emperor",
        "a plan batched with a write holds the write until Consul has reviewed the plan",
        TOOL_CALLS,
    ),
    ("emperor", "a status-only update holds nothing", TOOL_CALLS),
    (
        "emperor",
        "a reply after a tool call is not guarded",
        TOOL_CALLS,
    ),
    ("emperor", "a reply under a plan is not guarded", TOOL_CALLS),
    (
        "emperor",
        "guard.ratio::settle leaves the shown text in the history exactly once",
        NO_CONTEXT,
    ),
    (
        "emperor",
        "a closed-book turn whose probe finds no lookup needed keeps its reply",
        NO_TURN,
    ),
    (
        "emperor",
        "a closed-book turn that needs a lookup gives the cascade's answer, not the drafted reply",
        NO_TURN,
    ),
    (
        "emperor",
        "a closed-book turn that needs a lookup and has no confident tier says unknown",
        NO_TURN,
    ),
    (
        "emperor",
        "a closed-book turn whose probe fails keeps the drafted reply",
        NO_TURN,
    ),
];

/// The tests that ran, and those that did not pass as `(package, test, message)`.
fn run_package(name: &str) -> (usize, Vec<(String, String, String)>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut reg = ratio::MemoryRegistry::new();
    for n in ["consul", "emperor", "aedile", "apparitor", "quaestor"] {
        add_dir(&mut reg, &package(n), &root.join(n));
    }
    let builtin = ratio::MemoryRegistry::new();
    let qualified = ratio::QualifiedName::parse(&format!("user:{name}")).unwrap();
    let loaded = ratio::Loader::new(&reg, &builtin).load(&qualified);
    let opts = TestOptions {
        files: TestFiles::folder(&root.join(name)),
        ..TestOptions::default()
    };
    let report = ratio::test::run(&loaded, &opts).unwrap_or_else(|e| panic!("{name}: {e}"));
    let not_passed = report
        .tests
        .iter()
        .filter(|t| t.outcome != TestOutcome::Passed)
        .map(|t| {
            (
                name.to_string(),
                t.name.clone(),
                t.message.clone().unwrap_or_else(|| "failed".into()),
            )
        })
        .collect();
    (report.tests.len(), not_passed)
}

#[test]
fn every_package_test_block_passes() {
    let mut not_passed = Vec::new();
    for (name, at_least) in [
        ("consul", 20),
        ("emperor", 16),
        ("aedile", 9),
        ("apparitor", 6),
        ("quaestor", 8),
    ] {
        let (ran, wrong) = run_package(name);
        assert!(ran >= at_least, "{name}: only {ran} tests ran");
        not_passed.extend(wrong);
    }
    let mut unexpected = Vec::new();
    let mut skipped = 0;
    for (pkg, test, message) in &not_passed {
        let listed = SKIPPED
            .iter()
            .any(|(p, t, m)| p == pkg && t == test && message.starts_with(m));
        if listed {
            skipped += 1;
            eprintln!("skipped (Ratio v0.7.0 testing host): {pkg}: {test}");
        } else {
            unexpected.push(format!("{pkg}: {test}: {message}"));
        }
    }
    assert!(unexpected.is_empty(), "failing tests: {unexpected:#?}");
    assert_eq!(
        skipped,
        SKIPPED.len(),
        "an allowlisted test now passes or the table is stale: {not_passed:#?}"
    );
}
