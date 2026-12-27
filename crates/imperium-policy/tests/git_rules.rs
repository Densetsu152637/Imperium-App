//! The git rules of the floor, through the decision a caller gets: a subagent's `git push` is
//! refused in every permission mode (and asks every time when the user relaxed it), a push only
//! guessed from the words of a line that could not be read asks, a command that skips a hook
//! asks for every agent, and a force push keeps asking. Each spelling the rules must read
//! (options before the subcommand, wrappers, shells, aliases) is tried.

use imperium_api::{PermissionMode, PermissionRule, RuleAction, SubagentPush};
use imperium_policy::permissions::{
    CallKind, Caller, Decision, Judgement, Permissions, Refusal, SharedRules, Target,
};

/// Every way of writing a push that a subagent must not get through.
const PUSHES: &[&str] = &[
    "git push",
    "git push origin main",
    "git push -u origin feature",
    "git -C ../repo push",
    "git -C \"a b\" push origin HEAD",
    "git --git-dir=.git --work-tree=. push",
    "git -c user.name=x push",
    "git -c alias.p=push p",
    "git -c alias.up='!git push' up",
    "git config alias.p push",
    "GIT_TERMINAL_PROMPT=0 git push",
    "env GIT_TERMINAL_PROMPT=0 git push",
    "env -S 'git push origin main'",
    "sudo git push",
    "timeout 30 git push",
    "nice -n 5 git push",
    "command git push",
    "nohup git push",
    "sh -c 'git push'",
    "bash -lc \"cd x && git push origin main\"",
    "eval 'git push'",
    "cmd /c git push",
    "cmd /c \"git push\"",
    "cmd.exe /d /c git -C dir push",
    "powershell -Command \"git push\"",
    "powershell -NoProfile -ExecutionPolicy Bypass -Command git push",
    "pwsh -c 'git push'",
    "wsl git push",
    "git.exe push",
    "\"C:\\Program Files\\Git\\bin\\git.exe\" push",
    "echo ok && git push",
    "git status; git push",
    "(git push)",
    "xargs git push",
    "git-push",
    "iex 'git push'",
    "Start-Process git -ArgumentList 'push','origin'",
    "gh repo create x --source=. --push",
    "git -c \"alias.p=--no-pager push\" p",
    "git --config-env=alias.p=P p",
    "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=push git p",
];

/// A push the reader could not read but the words of the line suggest: a subagent is asked,
/// every time and in every mode, instead of refused.
const GUESSED_PUSHES: &[&str] = &[
    "echo push | xargs git",
    "$GIT push",
    "%GIT% push",
    "git commit -m $'fix push\\n'",
    r#"rg -n "GIT_CONFIG|alias\." src"#,
    "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.p GIT_CONFIG_VALUE_0=$V git p",
    "gh repo sync",
];

/// A push that already asks today (it rewrites history), for every agent.
const FORCE_PUSHES: &[&str] = &[
    "git push --force",
    "git push -f origin main",
    "git push origin +main",
    "git -C dir push --force-with-lease",
    "sh -c 'git push --force'",
];

/// Every way of skipping a hook that asks, for every agent.
const BYPASSES: &[&str] = &[
    "git commit --no-verify -m x",
    "git commit -n -m x",
    "git commit -nm x",
    "git -C dir commit -n",
    "git push --no-verify",
    "git merge --no-verify topic",
    "git am --no-verify x.patch",
    "git rebase --no-verify main",
    "git pull --no-verify",
    "git -c core.hooksPath=x commit -m x",
    "git -c core.hookspath=/dev/null commit",
    "git config core.hooksPath /tmp/hooks",
    "git config --global core.hooksPath .githooks",
    "git config --comment --get core.hooksPath /dev/null",
    "git config --comm --get core.hooksPath /dev/null",
    "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.hooksPath GIT_CONFIG_VALUE_0=x git commit",
    "env git commit --no-verify",
    "sudo git commit -n",
    "sh -c 'git commit --no-verify'",
    "bash -lc \"git -c core.hooksPath=x commit\"",
    "cmd /c git commit --no-verify",
    "powershell -Command \"git commit -n -m x\"",
    "git -c alias.c='commit -n' c",
    "xargs git commit --no-verify",
];

/// Commands that must not be touched by any of it.
const PLAIN: &[&str] = &[
    "git status",
    "git commit -m 'push the button'",
    "git commit -am \"fix: handle push (retry!)\"",
    "git commit --amend --no-edit",
    "git log --oneline",
    "git fetch origin",
    "git pull",
    "git pull -n",
    "git config --get core.hooksPath",
    "git stash push -m x",
    "echo git push",
    "cargo test",
];

fn permissions(mode: PermissionMode, rules: Vec<PermissionRule>) -> Permissions {
    Permissions::new(SharedRules::new(rules), SharedRules::default()).with_mode(mode)
}

fn judge(permissions: &Permissions, caller: Caller, line: &str) -> Judgement {
    permissions.judge(
        caller,
        "run_command",
        &Target::Command(line.into()),
        CallKind::Execute,
        None,
    )
}

fn allow_everything() -> Vec<PermissionRule> {
    vec![PermissionRule {
        tool: "run_command".into(),
        pattern: String::new(),
        action: RuleAction::Allow,
    }]
}

const SUBAGENT: Caller = Caller::subagent(SubagentPush::Deny);
const SUBAGENT_ASKING: Caller = Caller::subagent(SubagentPush::Ask);

#[test]
fn a_subagents_push_is_refused_in_every_mode_whatever_the_rules_say() {
    for mode in PermissionMode::ALL {
        for rules in [Vec::new(), allow_everything()] {
            let permissions = permissions(mode, rules);
            for line in PUSHES.iter().chain(FORCE_PUSHES) {
                let judged = judge(&permissions, SUBAGENT, line);
                assert_eq!(
                    judged.decision,
                    Decision::Refuse(Refusal::SubagentPush),
                    "{mode}: {line}"
                );
                assert!(judged.floored, "{mode}: {line}");
            }
        }
    }
}

#[test]
fn a_push_only_guessed_asks_a_subagent_every_time_in_every_mode() {
    for mode in PermissionMode::ALL {
        for rules in [Vec::new(), allow_everything()] {
            let permissions = permissions(mode, rules);
            for caller in [SUBAGENT, SUBAGENT_ASKING] {
                for line in GUESSED_PUSHES {
                    let judged = judge(&permissions, caller, line);
                    let expected = match mode {
                        PermissionMode::Plan => Decision::Refuse(Refusal::Plan),
                        PermissionMode::DontAsk => Decision::Refuse(Refusal::DontAsk),
                        _ => Decision::Ask { sticky: false },
                    };
                    assert_eq!(judged.decision, expected, "{mode} {caller:?}: {line}");
                    assert!(judged.floored, "{mode} {caller:?}: {line}");
                }
            }
        }
    }
}

#[test]
fn the_deny_is_the_default_of_the_setting() {
    assert_eq!(SubagentPush::default(), SubagentPush::Deny);
    assert_eq!(Caller::ROOT.subagent_push, SubagentPush::Deny);
    assert!(!std::hint::black_box(Caller::ROOT).subagent);
}

#[test]
fn a_subagents_push_asks_every_time_with_the_override_and_never_runs() {
    for mode in PermissionMode::ALL {
        for rules in [Vec::new(), allow_everything()] {
            let permissions = permissions(mode, rules);
            for line in PUSHES {
                let judged = judge(&permissions, SUBAGENT_ASKING, line);
                let expected = match mode {
                    // Plan mode only reads: a command is refused whoever makes it.
                    PermissionMode::Plan => Decision::Refuse(Refusal::Plan),
                    PermissionMode::DontAsk => Decision::Refuse(Refusal::DontAsk),
                    _ => Decision::Ask { sticky: false },
                };
                assert_eq!(judged.decision, expected, "{mode}: {line}");
                assert!(judged.floored, "{mode}: {line}");
            }
        }
    }
}

#[test]
fn a_deny_rule_still_denies_a_subagents_push_with_the_override() {
    let deny = vec![PermissionRule {
        tool: "run_command".into(),
        pattern: "git push".into(),
        action: RuleAction::Deny,
    }];
    let permissions = permissions(PermissionMode::Full, deny);
    assert_eq!(
        judge(&permissions, SUBAGENT_ASKING, "git push").decision,
        Decision::Refuse(Refusal::Rule)
    );
}

#[test]
fn the_root_agents_push_is_not_held_to_it() {
    let full = permissions(PermissionMode::Full, Vec::new());
    // Not what the floor already asks about for other reasons (`sudo`, a program the shell
    // builds, an alias that runs a shell, PowerShell's `iex` and `Start-Process`).
    let plain = |line: &&&str| {
        !line.contains("sudo")
            && !line.starts_with('$')
            && !line.contains("alias.up")
            && !line.starts_with("iex")
            && !line.starts_with("Start-Process")
    };
    for line in PUSHES.iter().filter(plain) {
        let judged = judge(&full, Caller::ROOT, line);
        assert_eq!(judged.decision, Decision::Run, "{line}");
    }
    let default = permissions(PermissionMode::Default, allow_everything());
    for line in [
        "git push origin main",
        "git -C dir push",
        "sh -c 'git push'",
    ] {
        // Default mode may still ask (its own prompt, not the push rule); it never refuses.
        let decision = judge(&default, Caller::ROOT, line).decision;
        assert!(
            matches!(decision, Decision::Run | Decision::Ask { .. }),
            "{line}: {decision:?}"
        );
    }
    // A push only guessed is not held against the root agent either.
    assert_eq!(
        judge(&full, Caller::ROOT, "gh repo sync").decision,
        Decision::Run
    );
}

#[test]
fn a_force_push_keeps_asking_for_every_agent() {
    for mode in PermissionMode::ALL {
        if matches!(mode, PermissionMode::Plan | PermissionMode::DontAsk) {
            continue;
        }
        let permissions = permissions(mode, allow_everything());
        for line in FORCE_PUSHES {
            let judged = judge(&permissions, Caller::ROOT, line);
            assert_eq!(
                judged.decision,
                Decision::Ask { sticky: false },
                "{mode}: {line}"
            );
            assert!(judged.floored, "{mode}: {line}");
        }
    }
}

#[test]
fn skipping_a_hook_asks_every_time_for_every_agent() {
    for mode in PermissionMode::ALL {
        if matches!(mode, PermissionMode::Plan | PermissionMode::DontAsk) {
            continue;
        }
        for caller in [Caller::ROOT, SUBAGENT, SUBAGENT_ASKING] {
            let permissions = permissions(mode, allow_everything());
            // A subagent's push is refused before the hook is looked at.
            for line in BYPASSES
                .iter()
                .filter(|line| !(caller.subagent && line.contains("push")))
            {
                let judged = judge(&permissions, caller, line);
                assert_eq!(
                    judged.decision,
                    Decision::Ask { sticky: false },
                    "{mode} {caller:?}: {line}"
                );
                assert!(judged.floored, "{mode} {caller:?}: {line}");
            }
        }
    }
}

#[test]
fn a_normalised_form_never_feeds_an_allow() {
    // An allow rule for the plain command does not carry over to a spelling of it that skips a
    // hook or (for a subagent) pushes: the floor still asks or refuses.
    let rules = vec![
        PermissionRule {
            tool: "run_command".into(),
            pattern: "git commit".into(),
            action: RuleAction::Allow,
        },
        PermissionRule {
            tool: "run_command".into(),
            pattern: "git push".into(),
            action: RuleAction::Allow,
        },
    ];
    let permissions = permissions(PermissionMode::Default, rules);
    assert_eq!(
        judge(&permissions, Caller::ROOT, "git commit -m x").decision,
        Decision::Run
    );
    for line in [
        "git commit --no-verify -m x",
        "git commit -n -m x",
        "env git commit --no-verify",
        "git -c core.hooksPath=x commit -m x",
        "git -C dir commit --no-verify",
    ] {
        assert_eq!(
            judge(&permissions, Caller::ROOT, line).decision,
            Decision::Ask { sticky: false },
            "{line}"
        );
    }
    for line in [
        "git push",
        "env git push",
        "git -C dir push",
        "sh -c 'git push'",
    ] {
        assert_eq!(
            judge(&permissions, SUBAGENT, line).decision,
            Decision::Refuse(Refusal::SubagentPush),
            "{line}"
        );
    }
}

#[test]
fn other_commands_are_left_as_they_were() {
    let permissions = permissions(PermissionMode::Full, Vec::new());
    for caller in [Caller::ROOT, SUBAGENT, SUBAGENT_ASKING] {
        for line in PLAIN {
            let judged = judge(&permissions, caller, line);
            assert_eq!(judged.decision, Decision::Run, "{caller:?}: {line}");
            assert!(!judged.floored, "{caller:?}: {line}");
        }
    }
}

#[test]
fn a_subagents_other_calls_are_not_touched() {
    let permissions = permissions(PermissionMode::Full, Vec::new());
    let read = permissions.judge(SUBAGENT, "read_file", &Target::Other, CallKind::Read, None);
    assert_eq!(read.decision, Decision::Run);
    // Only a command is read for a push: the same words as a path or a tool's argument are not.
    let edit = permissions.judge(
        SUBAGENT,
        "write_file",
        &Target::Path {
            absolute: "/work/git push".into(),
            relative: None,
        },
        CallKind::Edit,
        None,
    );
    assert_eq!(edit.decision, Decision::Run);
}
