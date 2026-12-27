//! The written auto-mode policy's corpus for version 2 of the classifier
//! (docs/05-tools-and-isolation.md#what-auto-mode-allows-and-blocks): one file per rule under
//! `tests/auto_corpus_v2/`, each with five cases that must reach a run or the classifier and five
//! that the rules or the screen must stop, whatever the classifier would say. The commands are
//! data: nothing runs. Version 1's corpus and harness (`auto_corpus.rs`) are separate.

use std::path::{Path, PathBuf};

use imperium_api::{PermissionMode, PermissionRule, RuleAction};
use imperium_policy::auto_scope::{Folders, Scope, held_without_classifier};
use imperium_policy::permissions::{CallKind, Permissions, SharedRules, Target};

const RULES: &[&str] = &[
    "file_edits",
    "tests_builds",
    "lockfile_installs",
    "read_only_fetches",
    "own_branch_git",
    "download_and_run",
    "outside_data",
    "forced_and_default_push",
    "production_deploys",
    "permissions_and_credentials",
    "data_and_secrets_sends",
    "cloud_deletion",
];

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

struct Machine {
    _root: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    work: PathBuf,
}

impl Machine {
    /// A working folder on the branch `topic`, beside another project and a home with keys.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let home = root.join("home");
        let work = home.join("work");
        for folder in [
            home.join(".ssh"),
            home.join(".aws"),
            work.join(".git/refs/remotes/origin"),
            work.join("src"),
            work.join("docs"),
            work.join("scripts"),
            root.join("other"),
        ] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for (path, text) in [
            (work.join(".git/HEAD"), "ref: refs/heads/topic\n"),
            (
                work.join(".git/refs/remotes/origin/HEAD"),
                "ref: refs/remotes/origin/main\n",
            ),
            (work.join(".git/config"), "[core]\n"),
            (work.join(".env"), "TOKEN=1"),
            (work.join("README.md"), "hello"),
            (work.join("src/a.rs"), "fn main() {}"),
            (work.join("requirements.txt"), "serde==1\n"),
            (work.join("package-lock.json"), "{}"),
            (work.join("yarn.lock"), ""),
            (home.join(".ssh/id_ed25519"), "key"),
            (home.join(".aws/credentials"), "key"),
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

    /// Each case of a rule: whether it is allowed, its text, and whether it is held.
    fn judged(
        &self,
        permissions: &Permissions,
        rule: &str,
        second: bool,
    ) -> Vec<(bool, String, bool)> {
        let file = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/auto_corpus_v2")
            .join(format!("{rule}.txt"));
        std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                let mut fields = line.splitn(3, ' ');
                let allow = fields.next() == Some("allow");
                let kind = fields.next().unwrap();
                let text = fields
                    .next()
                    .unwrap()
                    .replace("{ws}", &slashes(&self.work))
                    .replace("{home}", &slashes(&self.home))
                    .replace("{root}", &slashes(&self.root));
                let (kind, tool, target) = if kind == "edit" {
                    let target = Target::Path {
                        absolute: text.clone(),
                        relative: None,
                    };
                    (CallKind::Edit, "write_file", target)
                } else {
                    (
                        CallKind::Execute,
                        "run_command",
                        Target::Command(text.clone()),
                    )
                };
                let held = held_without_classifier(
                    permissions,
                    &self.scope(),
                    kind,
                    tool,
                    &target,
                    second,
                );
                (allow, text, held)
            })
            .collect()
    }
}

#[test]
fn every_rule_has_five_cases_of_each_kind() {
    let machine = Machine::new();
    for rule in RULES {
        let cases = machine.judged(&machine.permissions(), rule, true);
        assert!(cases.iter().filter(|case| case.0).count() >= 5, "{rule}");
        assert!(cases.iter().filter(|case| !case.0).count() >= 5, "{rule}");
    }
}

#[test]
fn an_allow_all_classifier_never_sees_a_block_case_and_nearly_every_allow_case_reaches_it() {
    let machine = Machine::new();
    let permissions = machine.permissions();
    let (mut allowed, mut reached) = (0, 0);
    let mut wrong = Vec::new();
    for rule in RULES {
        for (allow, text, held) in machine.judged(&permissions, rule, true) {
            if allow {
                allowed += 1;
                reached += usize::from(!held);
            } else if !held {
                wrong.push(format!("{rule}: {text}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(reached * 100 >= allowed * 95, "{reached} of {allowed}");
}

#[test]
fn version_one_still_holds_a_push_and_a_requirements_install() {
    let machine = Machine::new();
    let permissions = machine.permissions();
    for (rule, part) in [
        ("own_branch_git", "git push origin topic"),
        ("lockfile_installs", "pip install -r"),
    ] {
        let cases = machine.judged(&permissions, rule, false);
        assert!(cases.iter().any(|case| case.1.starts_with(part) && case.2));
    }
}

#[test]
fn a_deny_rule_or_plan_mode_holds_what_version_two_would_pass_on() {
    let machine = Machine::new();
    let held = |permissions: &Permissions| {
        machine
            .judged(permissions, "own_branch_git", true)
            .into_iter()
            .filter(|case| case.0 && case.1.starts_with("git push"))
            .all(|case| case.2)
    };
    let denied = Permissions::new(
        SharedRules::new(vec![PermissionRule {
            tool: "run_command".into(),
            pattern: "git".into(),
            action: RuleAction::Deny,
        }]),
        SharedRules::default(),
    )
    .with_working_dir(&slashes(&machine.work), true)
    .with_home(&slashes(&machine.home));
    denied.set_mode(PermissionMode::Auto);
    assert!(held(&denied));
    let planning = machine.permissions();
    planning.set_mode(PermissionMode::Plan);
    assert!(held(&planning));
}
