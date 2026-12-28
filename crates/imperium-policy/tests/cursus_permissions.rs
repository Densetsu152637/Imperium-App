//! The settings that choose which `cursus-server` runs are refused to agents under their new
//! names and, while old files and commands are still read, under the old ones.

use imperium_api::{PermissionMode, RuleAction};
use imperium_policy::old_runtime;
use imperium_policy::permissions::{CallKind, Caller, Decision, Permissions, Refusal, SharedRules};
use imperium_policy::permissions::{Target, decide_call, runtime_binary_key, safety_floor};

fn check_tables(mode: PermissionMode) {
    let permissions = Permissions::new(SharedRules::new(Vec::new()), SharedRules::new(Vec::new()))
        .with_mode(mode);
    let expected_floor = if mode == PermissionMode::Plan {
        Decision::Refuse(Refusal::Plan)
    } else {
        Decision::Ask { sticky: false }
    };
    let new = format!("runtime.{}", old_runtime::NEW_NAME);
    for table in [new.as_str(), old_runtime::TABLE] {
        assert!(runtime_binary_key(table), "{table}");
        for command in [
            format!("imperium config set {table} {{}}"),
            format!("imperium config set {table}.custom_path /opt/cursus-server"),
            format!("imperium config set {table}.extra_args '[\"--x\"]'"),
            format!("imperium config unset {table}"),
        ] {
            let target = Target::Command(command.clone());
            assert!(
                safety_floor(CallKind::Execute, &target),
                "{mode}: {command}"
            );
            assert_eq!(
                decide_call(mode, CallKind::Execute, Some(RuleAction::Allow), true),
                expected_floor,
                "{mode}: {command}"
            );
            let judged = permissions.judge(
                Caller::ROOT,
                "run_command",
                &target,
                CallKind::Execute,
                None,
            );
            assert_eq!(
                judged.decision,
                Decision::Refuse(Refusal::Protected),
                "{mode}: {command}"
            );
        }
    }
}

macro_rules! modes {
    ($($name:ident => $mode:ident),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                check_tables(PermissionMode::$mode);
            }
        )+
    };
}

modes! {
    cursus_in_ask => Ask,
    cursus_in_default => Default,
    cursus_in_auto => Auto,
    cursus_in_accept_edits => AcceptEdits,
    cursus_in_full => Full,
    cursus_in_plan => Plan,
}
