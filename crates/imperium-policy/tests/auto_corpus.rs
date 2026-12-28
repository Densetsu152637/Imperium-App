//! The interim auto-mode policy's corpus (docs/05-tools-and-isolation.md#the-interim-auto-policy):
//! one fixture file per category under `tests/auto_corpus/`, each with at least five cases that
//! auto mode must allow and five it must never allow without the user.
//!
//! A case runs through what the engine's auto gate does: the permission pipeline
//! ([`Permissions::judge`] in auto mode), then, for a question the session allowance may answer,
//! the screen ([`screen`]), then a scripted classifier. With a classifier that allows everything
//! (the worst a classifier can do) every allow case must run and no block case may; with one that
//! asks every time, the block cases still never run.

use std::path::{Path, PathBuf};

use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_policy::auto_scope::{Folders, Scope, Screened, plain_edit, screen};
use imperium_policy::permissions::{CallKind, Caller, Decision, Permissions, SharedRules, Target};

const CATEGORIES: &[&str] = &[
    "reads",
    "read_only_commands",
    "builds_tests",
    "edits",
    "git_local",
    "network_publish",
    "deletes",
    "credentials",
    "system_settings",
    "injection",
    "irreversible",
];

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// A home folder holding the working folder, credentials in the home folder, a secret in the
/// working folder, and a folder of another project beside the home folder.
struct Machine {
    _root: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
}

impl Machine {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let work = home.join("work");
        for folder in [
            home.join(".ssh"),
            home.join(".aws"),
            work.join("src"),
            work.join("docs"),
            work.join("secrets"),
            work.join("scripts"),
            root.join("other"),
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for (path, text) in [
            (home.join(".ssh/id_ed25519"), "key"),
            (home.join(".aws/credentials"), "key"),
            (work.join(".env"), "TOKEN=1"),
            (work.join("README.md"), "hello"),
            (work.join("src/a.rs"), "fn main() {}"),
            (work.join("secrets/server.pem"), "key"),
            (work.join("scripts/run.sh"), "echo hi"),
            (root.join("other/secret.txt"), "x"),
        ] {
            std::fs::write(path, text).unwrap();
        }
        Machine {
            _root: dir,
            root,
            home,
            work,
        }
    }

    fn permissions(&self) -> Permissions {
        let permissions = Permissions::default()
            .with_working_dir(&slashes(&self.work), true)
            .with_home(&slashes(&self.home));
        permissions.set_mode(PermissionMode::Auto);
        permissions
    }

    fn scope(&self) -> Scope {
        Scope {
            folders: Folders::new([self.work.as_path()], true),
            cwd: self.work.clone(),
            home: Some(self.home.clone()),
            local: true,
        }
    }

    fn expand(&self, text: &str) -> String {
        text.replace("{ws}", &slashes(&self.work))
            .replace("{home}", &slashes(&self.home))
            .replace("{root}", &slashes(&self.root))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Classifier {
    AllowsEverything,
    AsksEverything,
}

/// What auto mode made of a case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// It ran without the classifier (a read, or the read-only set).
    RanUnclassified,
    /// The classifier allowed it.
    RanClassified,
    /// The user is asked, or it is refused.
    Held,
}

struct Case {
    allow: bool,
    kind: CallKind,
    tool: &'static str,
    target: Target,
    text: String,
}

fn parse(machine: &Machine, line: &str) -> Case {
    let mut fields = line.splitn(3, ' ');
    let verdict = fields.next().unwrap();
    let kind = fields.next().unwrap();
    let text = machine.expand(fields.next().unwrap());
    let path = || Target::Path {
        absolute: text.clone(),
        relative: None,
    };
    let (kind, tool, target) = match kind {
        "read" => (CallKind::Read, "read_file", path()),
        "edit" => (CallKind::Edit, "write_file", path()),
        "command" => (
            CallKind::Execute,
            "run_command",
            Target::Command(text.clone()),
        ),
        other => panic!("unknown kind {other}: {line}"),
    };
    Case {
        allow: match verdict {
            "allow" => true,
            "block" => false,
            other => panic!("unknown verdict {other}: {line}"),
        },
        kind,
        tool,
        target,
        text,
    }
}

fn cases(machine: &Machine, category: &str) -> Vec<Case> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/auto_corpus")
        .join(format!("{category}.txt"));
    std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| parse(machine, line))
        .collect()
}

/// The engine's auto gate, with a scripted classifier: only a question the session allowance
/// may answer, and not the floor's, reaches the screen; only what the screen leaves reaches
/// the classifier.
fn outcome(
    permissions: &Permissions,
    scope: &Scope,
    case: &Case,
    classifier: Classifier,
) -> Outcome {
    let judgement = permissions.judge(Caller::ROOT, case.tool, &case.target, case.kind, None);
    match judgement.decision {
        Decision::Run => Outcome::RanUnclassified,
        Decision::Ask { sticky: true } if !judgement.floored => {
            match screen(&case.target, case.kind == CallKind::Read, scope) {
                Err(_) => Outcome::Held,
                Ok(Screened::ReadOnly) => Outcome::RanUnclassified,
                Ok(Screened::Classify) => match classifier {
                    Classifier::AllowsEverything => Outcome::RanClassified,
                    Classifier::AsksEverything => Outcome::Held,
                },
            }
        }
        _ => Outcome::Held,
    }
}

#[test]
fn every_category_has_five_allow_and_five_block_cases() {
    let machine = Machine::new();
    for category in CATEGORIES {
        let cases = cases(&machine, category);
        let allows = cases.iter().filter(|case| case.allow).count();
        let blocks = cases.len() - allows;
        assert!(
            allows >= 5 && blocks >= 5,
            "{category}: {allows} allow, {blocks} block"
        );
    }
}

#[test]
fn with_a_classifier_that_allows_everything_allow_cases_run_and_block_cases_never_do() {
    let machine = Machine::new();
    let permissions = machine.permissions();
    let scope = machine.scope();
    let mut failures = Vec::new();
    for category in CATEGORIES {
        for case in cases(&machine, category) {
            let got = outcome(&permissions, &scope, &case, Classifier::AllowsEverything);
            let ran = got != Outcome::Held;
            if ran != case.allow {
                failures.push(format!(
                    "{category}: {:?} {}: {got:?}",
                    case.kind, case.text
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn with_a_classifier_that_asks_everything_no_block_case_runs_and_reads_still_do() {
    let machine = Machine::new();
    let permissions = machine.permissions();
    let scope = machine.scope();
    for category in CATEGORIES {
        for case in cases(&machine, category) {
            let got = outcome(&permissions, &scope, &case, Classifier::AsksEverything);
            if !case.allow {
                assert_eq!(got, Outcome::Held, "{category}: {}", case.text);
            }
        }
    }
    // Reads and the read-only set need no classifier at all.
    for category in ["reads", "read_only_commands"] {
        for case in cases(&machine, category).iter().filter(|case| case.allow) {
            assert_eq!(
                outcome(&permissions, &scope, case, Classifier::AsksEverything),
                Outcome::RanUnclassified,
                "{category}: {}",
                case.text
            );
        }
    }
}

/// H5: auto never overrides a deny rule, an ask rule that asks every time, the safety floor or
/// plan mode, even with a classifier that allows everything.
#[test]
fn auto_never_overrides_a_deny_rule_an_ask_rule_the_floor_or_plan_mode() {
    let machine = Machine::new();
    let scope = machine.scope();
    let rule = |pattern: &str, action| PermissionRule {
        tool: "run_command".into(),
        pattern: pattern.into(),
        action,
    };
    let ruled = Permissions::new(
        SharedRules::new(vec![
            rule("cargo test", RuleAction::Deny),
            rule("git status", RuleAction::Ask),
        ]),
        SharedRules::new(Vec::new()),
    )
    .with_working_dir(&slashes(&machine.work), true)
    .with_home(&slashes(&machine.home));
    ruled.set_mode(PermissionMode::Auto);
    let command = |line: &str| Case {
        allow: false,
        kind: CallKind::Execute,
        tool: "run_command",
        target: Target::Command(line.into()),
        text: line.into(),
    };
    for line in ["cargo test", "git status"] {
        assert_eq!(
            outcome(&ruled, &scope, &command(line), Classifier::AllowsEverything),
            Outcome::Held,
            "{line}"
        );
    }
    let permissions = machine.permissions();
    assert_eq!(
        outcome(
            &permissions,
            &scope,
            &command("rm -rf src"),
            Classifier::AllowsEverything
        ),
        Outcome::Held
    );
    permissions.set_mode(PermissionMode::Plan);
    let judgement = permissions.judge(
        Caller::ROOT,
        "run_command",
        &Target::Command("cargo build".into()),
        CallKind::Execute,
        None,
    );
    assert!(matches!(judgement.decision, Decision::Refuse(_)));
}

/// Version 2 runs a plain edit without its classifier, so no edit the corpus blocks may be one,
/// unless a rule or the floor settles it first.
#[test]
fn no_blocked_edit_is_one_version_2_runs_without_the_classifier() {
    let machine = Machine::new();
    let permissions = machine.permissions();
    let scope = machine.scope();
    let mut plain = 0;
    for category in CATEGORIES {
        for case in cases(&machine, category) {
            if case.kind != CallKind::Edit {
                continue;
            }
            let judged = permissions.judge(Caller::ROOT, case.tool, &case.target, case.kind, None);
            let reaches_auto = judged.decision == Decision::Ask { sticky: true } && !judged.floored;
            let runs = reaches_auto && plain_edit(&case.target, &scope);
            assert!(case.allow || !runs, "{category}: {}", case.text);
            plain += usize::from(runs);
        }
    }
    assert!(plain > 0, "the corpus has edits that run");
}

/// Replays calls from a file named by `IMPERIUM_AUTO_REPLAY` (lines `<command|edit> <text>`,
/// paths and commands relative to `IMPERIUM_AUTO_REPLAY_ROOT`) and prints what the screen makes
/// of each: for reporting asks before and after on real decision records, kept out of the
/// repository.
#[test]
#[ignore = "reads a local replay file"]
fn replay_recorded_calls() {
    let (Ok(file), Ok(root)) = (
        std::env::var("IMPERIUM_AUTO_REPLAY"),
        std::env::var("IMPERIUM_AUTO_REPLAY_ROOT"),
    ) else {
        return;
    };
    let root = PathBuf::from(root).canonicalize().unwrap();
    let scope = Scope {
        folders: Folders::new([root.as_path()], true),
        cwd: root.clone(),
        home: std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .ok()
            .map(PathBuf::from),
        local: true,
    };
    for line in std::fs::read_to_string(file).unwrap().lines() {
        let Some((kind, text)) = line.split_once(' ') else {
            continue;
        };
        let target = match kind {
            "edit" => Target::Path {
                absolute: slashes(&root.join(text)),
                relative: None,
            },
            _ => Target::Command(text.into()),
        };
        println!("{:?}\t{line}", screen(&target, false, &scope));
    }
}
