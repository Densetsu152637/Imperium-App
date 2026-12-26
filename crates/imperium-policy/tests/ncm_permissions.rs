use imperium_api::{PermissionMode, RuleAction};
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
    let use_command = "imperium runtime ncm use /opt/ncm-server";
    assert_eq!(judge(use_command), expected_floor, "{mode}: {use_command}");

    let binary_commands = [
        "imperium config set runtime.ncm.custom_path /opt/ncm-server",
        "imperium config unset runtime.ncm.custom_path",
    ];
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

    for command in binary_commands.into_iter().chain([
        "imperium config set runtime.ncm.device cpu",
        "imperium config unset runtime.ncm.device",
    ]) {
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
    ncm_in_ask => Ask,
    ncm_in_default => Default,
    ncm_in_auto => Auto,
    ncm_in_accept_edits => AcceptEdits,
    ncm_in_full => Full,
    ncm_in_plan => Plan,
}
