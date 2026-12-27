use super::*;

fn record(package: &str, n: usize, session: &str) -> Record {
    Record {
        version: RECORD_VERSION,
        package: package.into(),
        tool: "propose_tool".into(),
        inputs: serde_json::json!({"name": package, "source": n.to_string()}),
        base_closure: None,
        source_hash: None,
        hypothesis: "h".into(),
        predicted_effect: "e".into(),
        session: session.into(),
        used: 0,
        promoted: false,
    }
}

fn disk() -> (tempfile::TempDir, CandidateDisk) {
    let dir = tempfile::tempdir().unwrap();
    let disk = CandidateDisk::new(dir.path().join("environment"));
    (dir, disk)
}

fn promote(path: &Path) {
    let mut record: Record = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    record.promoted = true;
    write(path, &record, true).unwrap();
}

#[test]
fn a_package_keeps_32_candidates_and_evicts_the_least_recently_used_unpromoted() {
    let (_dir, disk) = disk();
    let paths: Vec<_> = (0..MAX_CANDIDATES)
        .map(|n| disk.put(record("user:a", n, "s")).unwrap())
        .collect();
    promote(&paths[0]);
    disk.touch(&paths[1]);
    disk.put(record("user:a", 99, "s")).unwrap();
    assert!(paths[0].exists(), "promoted stays");
    assert!(paths[1].exists(), "just used stays");
    assert!(!paths[2].exists());
    assert_eq!(disk.candidates(&mut Vec::new()).len(), MAX_CANDIDATES);
}

#[test]
fn a_package_full_of_promoted_candidates_refuses_more() {
    let (_dir, disk) = disk();
    for n in 0..MAX_CANDIDATES {
        promote(&disk.put(record("user:a", n, "s")).unwrap());
    }
    assert!(disk.put(record("user:a", 99, "s")).is_err());
}

#[test]
fn only_16_packages_keep_live_candidates() {
    let (_dir, disk) = disk();
    let first = disk.put(record("user:p0", 0, "s")).unwrap();
    for n in 1..=MAX_PACKAGES {
        disk.put(record(&format!("user:p{n}"), 0, "s")).unwrap();
    }
    assert!(!first.exists());
    assert_eq!(disk.candidates(&mut Vec::new()).len(), MAX_PACKAGES);
}

#[test]
fn evidence_is_bounded_and_promoted_evidence_is_never_evicted() {
    let (_dir, disk) = disk();
    let paths: Vec<_> = (0..MAX_EVIDENCE)
        .map(|n| disk.add_evidence("user:a", n.into()).unwrap())
        .collect();
    disk.add_evidence("user:a", "one more".into()).unwrap();
    assert!(!paths[0].exists());
    assert_eq!(disk.evidence(&mut Vec::new()).len(), MAX_EVIDENCE);
    for (path, mut evidence) in disk.evidence(&mut Vec::new()) {
        evidence.promoted = true;
        write(&path, &evidence, true).unwrap();
    }
    assert!(disk.add_evidence("user:a", "refused".into()).is_err());
}

#[test]
fn a_corrupt_or_unknown_file_is_skipped_with_a_notice_and_never_overwritten() {
    let (_dir, disk) = disk();
    let path = disk.put(record("user:a", 0, "s")).unwrap();
    let mut newer = record("user:a", 0, "s");
    newer.version = RECORD_VERSION + 1;
    for bytes in [b"{".to_vec(), serde_json::to_vec(&newer).unwrap()] {
        std::fs::write(&path, &bytes).unwrap();
        let mut notices = Vec::new();
        assert!(disk.candidates(&mut notices).is_empty());
        assert_eq!(notices.len(), 1);
        assert!(disk.put(record("user:a", 0, "s")).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }
}

/// No package may be changed, and none resolves: a candidate is only data.
struct NoTargets;

impl CandidateTargets for NoTargets {
    fn registry(&self, name: &str) -> Result<Box<dyn Registry>, String> {
        Err(format!("this session offers no package `{name}`"))
    }
}

const TOOL: &str = "pub tool label() -> Int { 1 }";

fn propose_tool(candidates: &Candidates, n: usize) -> Result<String, String> {
    let arguments = serde_json::json!({
        "name": format!("tool{n}"), "source": TOOL,
        "hypothesis": "h", "predicted_effect": "e",
    });
    candidates.call(
        "propose_tool",
        &arguments.to_string(),
        &NoTargets,
        &mut Vec::new(),
    )
}

#[test]
fn proposals_are_limited_per_session_and_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("session.candidates.key");
    let open = || Candidates::open(dir.path().join("environment"), &key, "s").unwrap();
    let first = open();
    let id = propose_tool(&first, 0).unwrap();
    // Ratio gives tool proposals at most 12 of the 16 names of a session.
    let taken = (1..16).filter(|n| propose_tool(&first, *n).is_ok()).count();
    assert!(taken < 15, "a session's proposals are bounded");
    let again = open();
    let status = again.call(
        "candidate_status",
        &serde_json::json!({"id": id.parse::<i64>().unwrap()}).to_string(),
        &NoTargets,
        &mut Vec::new(),
    );
    assert!(status.unwrap().contains("pending"));
}

#[test]
fn built_in_and_unoffered_packages_take_no_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("k");
    let candidates = Candidates::open(dir.path().join("e"), &key, "s").unwrap();
    for name in ["std:consul", "user:other"] {
        let arguments = serde_json::json!({"name": name}).to_string();
        let answer = candidates.call("harness_knobs", &arguments, &NoTargets, &mut Vec::new());
        assert!(answer.is_err(), "{name}");
    }
}

#[test]
fn a_proposed_tool_is_never_run_by_an_evaluation() {
    let record = Record {
        version: 1,
        package: "user:p".into(),
        tool: "propose_tool".into(),
        inputs: serde_json::json!({}),
        base_closure: None,
        source_hash: None,
        hypothesis: String::new(),
        predicted_effect: String::new(),
        session: String::new(),
        used: 0,
        promoted: false,
    };
    assert!(trial(&NoTargets, &record).is_err());
}

#[test]
fn an_evaluation_answers_once_per_candidate_and_names_only_this_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("k");
    let candidates = Candidates::open(dir.path().join("e"), &key, "s").unwrap();
    assert_eq!(candidates.stored_name(1), None);
    assert_eq!(candidates.evaluation(1), None);
    candidates.keep_evaluation(1, "totals");
    assert_eq!(candidates.evaluation(1).as_deref(), Some("totals"));
}

#[test]
fn a_standing_range_covers_only_evolvable_numbers_inside_their_declaration() {
    use ::ratio::{Loader, MemoryRegistry, PackageId, PackageName, RelPath, Source};
    let source = r#"
meta { canary: "suite" }
tune(evolvable) STEPS: Int in 4..=60 = 12
tune(evolvable) STYLE: Str in ["brief", "full"] = "brief"
tune FIXED: Int in 1..=10 = 3
enum Method { quick, thorough }
tune(evolvable) METHOD: Method in [quick, thorough] = quick
tune(evolvable) ORDER: [Method] in [[quick], [quick, thorough]] = [quick]
"#;
    let package = PackageId::new(Source::User, PackageName::parse("app").unwrap());
    let entry = RelPath::parse("main.ratio").unwrap();
    let mut registry = MemoryRegistry::new();
    registry.set_entry(&package, entry.clone());
    registry.add_file(&package, entry, source.as_bytes().to_vec());
    let loaded = Loader::new(&registry, &MemoryRegistry::new())
        .load(&QualifiedName::parse("user:app").unwrap());
    let program = ::ratio::lower(&loaded, &::ratio::check(&loaded)).unwrap();
    let allows = |knob: &str, value: &str| knob_takes_range(&program, 0, knob, &[value.into()]);
    assert_eq!(allows("STEPS", "17"), Ok(()));
    // A unit enum is like a number; a stage list is structural and takes no range.
    assert_eq!(allows("METHOD", "thorough"), Ok(()));
    assert!(allows("ORDER", "quick").is_err());
    for (knob, value) in [
        ("STEPS", "61"),
        ("STEPS", "many"),
        // Text is instruction material, and a knob that is not evolvable is never tuned.
        ("STYLE", "brief"),
        ("FIXED", "3"),
        ("MISSING", "1"),
    ] {
        assert!(allows(knob, value).is_err(), "{knob} = {value}");
    }
}
