//! The persistent agent docs stay tied to what proves them: every row of the proof table in
//! `docs/14-projects-and-automation.md` names existing tests or a walk point of journey ENV-04.

use std::collections::HashSet;
use std::path::Path;

const JOURNEY: &str = "docs/journeys/environments/ENV-04-permissions-and-persistent-agents.md";

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn read(path: &str) -> String {
    std::fs::read_to_string(root().join(path)).expect(path)
}

/// The names of the functions in every Rust file below `dir`.
fn functions(dir: &Path, names: &mut HashSet<String>) {
    for entry in std::fs::read_dir(dir).expect("a source folder") {
        let path = entry.expect("a folder entry").path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "target") {
                functions(&path, names);
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            for rest in text.split("fn ").skip(1) {
                let end = rest
                    .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .unwrap_or(rest.len());
                names.insert(rest[..end].to_string());
            }
        }
    }
}

#[test]
fn every_agent_statement_has_an_existing_test_or_a_walk_point() {
    let mut names = HashSet::new();
    functions(&root().join("crates"), &mut names);
    let doc = read("docs/14-projects-and-automation.md");
    let journey = read(JOURNEY);
    let (_, table) = doc
        .split_once("## What proves the agent statements")
        .expect("the proof table");
    let mut rows = 0;
    for row in table.lines().filter(|line| line.starts_with('|')).skip(2) {
        let proof = row
            .trim_end_matches('|')
            .rsplit('|')
            .next()
            .expect("a proof column");
        let mut proven = false;
        for part in proof.split(',').map(str::trim) {
            if let Some(point) = part.strip_prefix("walk ") {
                assert!(
                    journey.contains(&format!("- {point}:")),
                    "no {point}: {row}"
                );
            } else {
                let test = part.trim_matches('`');
                assert!(names.contains(test), "no test {test}: {row}");
            }
            proven = true;
        }
        assert!(proven, "nothing proves: {row}");
        rows += 1;
    }
    assert!(rows > 0, "the proof table is empty");
}

#[test]
fn the_journey_covers_the_agent_page() {
    let journey = read(JOURNEY);
    let (steps, errors) = journey
        .split_once("Edge and error branches")
        .expect("error branches");
    for topic in [
        "Open its page",
        "one form",
        "Pause",
        "Answer its requests",
        "Read and edit its notes",
        "Running unattended",
    ] {
        assert!(steps.contains(topic), "no step about {topic}");
    }
    for step in ["| 7b |", "| 7e |", "| 7h |", "| 7j |"] {
        assert!(errors.contains(step), "no error branch for {step}");
    }
}
