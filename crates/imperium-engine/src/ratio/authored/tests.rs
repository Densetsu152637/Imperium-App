use super::*;

const VOTE: &str = r#"meta { version: "1.0.0" }

import authored:tally

pub harness vote(question: Untrusted<Str>, n: Int = 3) -> Untrusted<Str> {
  tally.count(question, n)
}
"#;

const TALLY: &str = r#"meta { version: "1.0.0" }

pub fn count(q: Untrusted<Str>, n: Int) -> Untrusted<Str> { q }
"#;

const HEAP: u64 = 1 << 20;

fn store(dir: &Path) -> AuthoredStore {
    AuthoredStore::new(
        AuthoredConfig {
            budget: imperium_config::RatioContainedBudget::default(),
            limits: Limits::default(),
            provider_tools: Default::default(),
        },
        &dir.join("s.jsonl"),
    )
}

fn write(store: &AuthoredStore, name: &str, source: &str) -> Written {
    store.write("root", name, source, "a test").unwrap()
}

/// `name` with nothing offered.
fn authored(store: &AuthoredStore, name: &str) -> Result<Callee, String> {
    callee(store, |name| Err(format!("`{name}` is not offered")), name)
}

fn refusal<T>(result: Result<T, String>) -> String {
    result.err().expect("refused")
}

/// A `user:` package as the daemon's registry would answer for an offered name.
fn user_program(source: &str) -> Program {
    let mut registry = MemoryRegistry::new();
    let id = PackageId::new(Source::User, PackageName::parse("app").unwrap());
    registry.set_entry(&id, entry_file());
    registry.add_file(&id, entry_file(), source.as_bytes().to_vec());
    super::super::compile(&registry, "user:app").unwrap()
}

#[test]
fn a_change_anywhere_in_the_closure_gives_a_new_closure_hash() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    assert!(write(&store, "tally", TALLY).closure_hash.is_some());
    let first = write(&store, "vote", VOTE);
    assert_eq!(
        (first.name.as_str(), first.version),
        ("authored:session/vote", 1)
    );
    assert_eq!(first.imports, ["authored:session/tally@1"]);
    assert_eq!(first.harnesses, [("vote".to_owned(), Ok(()))]);
    assert_eq!(first.diagnostics, Vec::<String>::new());
    let ran = authored(&store, "authored:session/vote").unwrap();
    assert_eq!(Some(ran.closure_hash), first.closure_hash);
    // What the user is shown to approve: every source of the closure, with its version.
    assert_eq!(ran.version, Some(1));
    assert_eq!(
        ran.sources,
        [
            ("authored:session/tally@1".to_owned(), TALLY.to_owned()),
            ("authored:session/vote@1".to_owned(), VOTE.to_owned()),
        ]
    );

    // The same source again is a new version of the same closure; a new import is not.
    let again = write(&store, "vote", VOTE);
    assert_eq!(
        (again.version, &again.closure_hash),
        (2, &first.closure_hash)
    );
    write(&store, "tally", &TALLY.replace("{ q }", "{ q + q }"));
    let changed = authored(&store, "authored:vote").unwrap();
    assert_ne!(Some(changed.closure_hash), first.closure_hash);
}

#[test]
fn a_resumed_session_has_its_packages_and_the_newest_version_decides() {
    let dir = tempfile::tempdir().unwrap();
    let first = write(&store(dir.path()), "tally", TALLY);
    write(&store(dir.path()), "vote", VOTE);
    let resumed = store(dir.path());
    assert!(authored(&resumed, "authored:session/vote.vote").is_ok());
    // A newer version with errors is what the name means: the older one does not stand in.
    let broken = write(
        &resumed,
        "tally",
        "pub fn count(q: Untrusted<Str>) -> Str { trust(q, because: \"mine\") }\n",
    );
    assert_eq!((first.version, broken.version), (1, 2));
    assert_eq!(broken.closure_hash, None);
    assert!(
        broken.diagnostics.iter().any(|d| d.contains("C0042")),
        "{:?}",
        broken.diagnostics
    );
    let why = refusal(authored(&resumed, "authored:session/vote"));
    assert!(why.contains("has errors"), "{why}");
    // A file that is not one this session wrote refuses the area.
    std::fs::write(dir.path().join("s.harnesses/tally/2.json"), "{").unwrap();
    let why = refusal(authored(&store(dir.path()), "authored:session/vote"));
    assert!(why.contains("version 2"), "{why}");
}

#[test]
fn a_name_or_size_outside_the_limits_stores_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    for name in ["std:vote", "session/vote", "../vote", "con", ""] {
        refusal(store.write("root", name, TALLY, ""));
    }
    let large = "x".repeat(MAX_AUTHORED_BYTES + 1);
    refusal(store.write("root", "vote", &large, ""));
    refusal(store.write(
        "root",
        "vote",
        TALLY,
        &"x".repeat(MAX_DESCRIPTION_BYTES + 1),
    ));
    assert!(!dir.path().join("s.harnesses").exists());

    for n in 0..MAX_NAMES {
        write(&store, &format!("p{n}"), TALLY);
    }
    assert!(refusal(store.write("root", "one_more", TALLY, "")).contains("16"));
    assert!(!dir.path().join("s.harnesses/one_more").exists());
    for _ in 1..MAX_VERSIONS {
        write(&store, "p0", TALLY);
    }
    assert!(refusal(store.write("root", "p0", TALLY, "")).contains("32"));
}

#[test]
fn a_name_that_differs_only_in_case_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    write(&store, "vote", TALLY);
    assert!(refusal(store.write("root", "Vote", TALLY, "")).contains("case"));
}

#[test]
fn an_authored_package_is_reached_by_its_qualified_name_only() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    assert!(refusal(authored(&store, "authored:session/vote")).contains("write one"));
    write(&store, "tally", TALLY);
    write(&store, "vote", VOTE);
    assert!(refusal(authored(&store, "vote")).contains("not offered"));
    assert!(refusal(authored(&store, "authored:env/vote")).contains("this session"));
    assert!(refusal(authored(&store, "authored:session/other")).contains("tally, vote"));
    // It has no harness to run, and none of another name.
    let tally = authored(&store, "authored:session/tally").unwrap();
    assert!(refusal(tally.start("{}", HEAP)).contains("none a model may run"));
    let missing = authored(&store, "authored:session/vote.judge").unwrap();
    assert!(refusal(missing.start("{}", HEAP)).contains("a model may run: vote"));
}

const OFFERED: &str = r#"
pub harness ranked(items: [Untrusted<Str>], top: Int = 3) -> Int { top }
pub harness worded(query: Untrusted<Str>, wording: Str = "Be brief") -> Int { 1 }
harness private(query: Untrusted<Str>) -> Int { 1 }
"#;

/// Arguments are untrusted whatever the package's source, so a harness of the user's own with a
/// parameter that holds trusted text is refused, by its name, as a private one is.
#[test]
fn a_harness_with_a_trusted_parameter_is_refused_by_name_from_every_source() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let program = user_program(OFFERED);
    let offered = |name: &str| match name {
        "user:app" => Ok(program.clone()),
        other => Err(format!("`{other}` is not offered")),
    };
    for (harness, why) in [("worded", "`wording`"), ("private", "not `pub`")] {
        let called = callee(&store, offered, &format!("user:app.{harness}")).unwrap();
        let refused = refusal(called.start(r#"{"query": "q"}"#, HEAP));
        assert!(
            refused.starts_with(&format!("user:app.{harness} is not runnable by models"))
                && refused.contains(why),
            "{refused}"
        );
    }
    // The one that is left needs no name.
    let started = callee(&store, offered, "user:app")
        .unwrap()
        .start(r#"{"items": ["a"]}"#, HEAP)
        .unwrap();
    assert_eq!(started.name, "user:app.ranked");
    assert_eq!(started.arguments.len(), 1);

    // An authored package with such a harness has errors, so it does not run at all.
    let written = write(&store, "bad", "pub harness h(x: Str) -> Int { 1 }\n");
    assert_eq!(written.closure_hash, None);
    assert!(written.harnesses[0].1.is_err());
    refusal(authored(&store, "authored:session/bad.h"));
}

#[test]
fn arguments_that_do_not_fit_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(dir.path());
    let program = user_program(OFFERED);
    let called = callee(&store, |_| Ok(program.clone()), "user:app").unwrap();
    for bad in [
        "[1]",
        "{}",
        r#"{"items": "a"}"#,
        r#"{"items": [], "rogue": 1}"#,
        r#"{"items": [], "items": ["b"]}"#,
    ] {
        let why = refusal(called.start(bad, HEAP));
        assert!(why.starts_with("user:app.ranked did not run"), "{why}");
    }
}
