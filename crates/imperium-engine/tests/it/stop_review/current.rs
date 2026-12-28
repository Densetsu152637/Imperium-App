//! Run the shipped Consul and Emperor gate code through Ratio's scripted test host.

use ratio::test::{TestFiles, TestOptions};
use ratio::{Loader, MemoryRegistry, PackageId, PackageName, QualifiedName, RelPath, Source};
use serde_json::Value;
use sha2::{Digest, Sha256};

const PACKAGE: &str = "stop_review";
const BASELINE: &str = include_str!("baseline.json");
const RATIO_REV: &str = include_str!("../../../../../harnesses/RATIO_REV");
const CONSUL: [(&str, &str); 4] = [
    (
        "main.ratio",
        include_str!("../../../../../harnesses/consul/main.ratio"),
    ),
    (
        "review.ratio",
        include_str!("../../../../../harnesses/consul/review.ratio"),
    ),
    (
        "methods.ratio",
        include_str!("../../../../../harnesses/consul/methods.ratio"),
    ),
    (
        "shots.ratio",
        include_str!("../../../../../harnesses/consul/shots.ratio"),
    ),
];
const GATE: &str = include_str!("../../../../../harnesses/emperor/gate.ratio");

pub(super) fn sha256(bytes: &[u8]) -> String {
    ratio::tape::hex(&Sha256::digest(bytes))
}

fn add_package(registry: &mut MemoryRegistry, name: &str, files: &[(&str, &str)]) {
    let package = PackageId::new(
        Source::User,
        PackageName::parse(name).expect("package name"),
    );
    for (name, source) in files {
        let path = RelPath::parse(name).expect("package-relative file");
        if *name == "main.ratio" {
            registry.set_entry(&package, path.clone());
        }
        registry.add_file(&package, path, source.as_bytes().to_vec());
    }
}

#[test]
fn pinned_current_review_runs_the_shipped_harnesses() {
    let expected: Value = serde_json::from_str(BASELINE).expect("current review baseline");
    assert_eq!(Some(ratio::VERSION), expected["ratio_version"].as_str());
    assert_eq!(Some(RATIO_REV.trim()), expected["ratio_revision"].as_str());

    let check = |path: &str, source: &str| {
        assert_eq!(
            Some(sha256(source.as_bytes()).as_str()),
            expected["source_sha256"][path].as_str(),
            "{path} changed; reconsider the pinned counterexamples",
        );
    };
    for (name, source) in CONSUL {
        check(&format!("harnesses/consul/{name}"), source);
    }
    check("harnesses/emperor/gate.ratio", GATE);

    let mut registry = MemoryRegistry::new();
    add_package(&mut registry, "consul", &CONSUL);
    add_package(
        &mut registry,
        PACKAGE,
        &[
            ("main.ratio", include_str!("current.ratio")),
            ("gate.ratio", GATE),
        ],
    );
    let name = QualifiedName::parse(&format!("user:{PACKAGE}")).expect("qualified package name");
    let standard = ratio::StdRegistry::embedded();
    let loaded = Loader::new(&registry, &standard).load(&name);
    let options = TestOptions {
        filter: Some("the shipped review".into()),
        strict_script: true,
        files: TestFiles::Embedded {
            fixtures: vec![("baseline".into(), BASELINE.into())],
            goldens: vec![],
        },
        ..TestOptions::default()
    };
    let report = ratio::test::run(&loaded, &options).expect("run the pinned Ratio package");
    assert_eq!(report.tests.len(), 3, "{report:#?}");
    assert_eq!(report.passed, 3, "{report:#?}");
    assert!(report.tests.iter().all(|test| test.tool_calls == 0));
}
