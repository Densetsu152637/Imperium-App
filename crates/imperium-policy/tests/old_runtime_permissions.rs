//! The commands and settings under the name Cursus had before are still refused to agents.

use imperium_api::{PermissionMode, RuleAction};
use imperium_policy::old_runtime::{NAME, TABLE};
use imperium_policy::permissions::{CallKind, Caller, Decision, Permissions, Refusal, SharedRules};
use imperium_policy::permissions::{Target, decide_call, safety_floor};

fn check_commands(mode: PermissionMode) {
    let permissions = Permissions::new(SharedRules::new(Vec::new()), SharedRules::new(Vec::new()))
        .with_mode(mode);
    let expected_floor = if mode == PermissionMode::Plan {
        Decision::Refuse(Refusal::Plan)
    } else {
        Decision::Ask { sticky: false }
    };

    let judge = |line: &str| {
        permissions
            .judge(
                Caller::ROOT,
                "run_command",
                &Target::Command(line.into()),
                CallKind::Execute,
                None,
            )
            .decision
    };
    let use_command = format!("imperium runtime {NAME} use /opt/{NAME}-server");
    let use_command = use_command.as_str();
    assert_eq!(judge(use_command), expected_floor, "{mode}: {use_command}");

    let set_binary = format!("imperium config set {TABLE}.custom_path /opt/{NAME}-server");
    let unset_binary = format!("imperium config unset {TABLE}.custom_path");
    let binary_commands = [set_binary.as_str(), unset_binary.as_str()];
    for command in [use_command].into_iter().chain(binary_commands) {
        let target = Target::Command(command.into());
        assert!(
            safety_floor(CallKind::Execute, &target),
            "{mode}: {command}"
        );
        assert_eq!(
            decide_call(mode, CallKind::Execute, Some(RuleAction::Allow), true),
            expected_floor,
            "{mode}: {command}"
        );
    }

    let set_device = format!("imperium config set {TABLE}.device cpu");
    let unset_device = format!("imperium config unset {TABLE}.device");
    for command in binary_commands
        .into_iter()
        .chain([set_device.as_str(), unset_device.as_str()])
    {
        assert_eq!(
            judge(command),
            Decision::Refuse(Refusal::Protected),
            "{mode}: {command}"
        );
    }
}

macro_rules! modes {
    ($($name:ident => $mode:ident),+ $(,)?) => {
        $(
            #[test]
            fn $name() {
                check_commands(PermissionMode::$mode);
            }
        )+
    };
}

modes! {
    old_runtime_in_ask => Ask,
    old_runtime_in_default => Default,
    old_runtime_in_auto => Auto,
    old_runtime_in_accept_edits => AcceptEdits,
    old_runtime_in_full => Full,
    old_runtime_in_plan => Plan,
}
