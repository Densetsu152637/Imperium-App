//! `pets.behaviours` runs the code of a pet package in the daemon, so an agent's command line
//! may not switch it, in any permission mode.

use imperium_api::PermissionMode;
use imperium_policy::permissions::{
    CallKind, Caller, Decision, Permissions, Refusal, SharedRules, Target,
};

#[test]
fn an_agent_may_not_switch_pet_behaviours_in_any_mode() {
    for mode in [
        PermissionMode::Ask,
        PermissionMode::Default,
        PermissionMode::Auto,
        PermissionMode::AcceptEdits,
        PermissionMode::Full,
        PermissionMode::Plan,
    ] {
        let permissions =
            Permissions::new(SharedRules::new(Vec::new()), SharedRules::new(Vec::new()))
                .with_mode(mode);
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
        for command in [
            "imperium config set pets.behaviours true",
            "imperium config unset pets.behaviours",
        ] {
            assert_eq!(
                judge(command),
                Decision::Refuse(Refusal::Protected),
                "{mode}: {command}"
            );
        }
        // The neighbouring setting stays an agent's to ask for.
        assert_ne!(
            judge("imperium config set pets.fidget false"),
            Decision::Refuse(Refusal::Protected),
            "{mode}"
        );
    }
}
