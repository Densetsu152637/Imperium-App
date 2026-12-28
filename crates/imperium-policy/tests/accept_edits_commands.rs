//! `accept_edits` with `permissions.accept_edits_commands`: in-scope file commands run, the
//! rest still asks.
#![cfg(unix)]

use imperium_api::PermissionMode;
use imperium_policy::permissions::{CallKind, Caller, Decision, Permissions, Target};

#[test]
fn file_commands_run_only_inside_the_folder_and_when_turned_on() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a"), "x").unwrap();
    std::os::unix::fs::symlink("/etc", dir.path().join("out")).unwrap();
    let decide = |on: bool, mode: PermissionMode, line: &str| {
        Permissions::default()
            .with_working_dir(&dir.path().to_string_lossy(), true)
            .with_accept_edits_commands(on)
            .with_mode(mode)
            .judge(
                Caller::ROOT,
                "run_command",
                &Target::Command(line.to_string()),
                CallKind::Execute,
                None,
            )
            .decision
    };
    for line in ["mkdir sub", "rm a", "cp a b", "mv a b", "sed -i 's/x/y/' a"] {
        assert_eq!(
            decide(true, PermissionMode::AcceptEdits, line),
            Decision::Run,
            "{line}"
        );
        assert_ne!(
            decide(false, PermissionMode::AcceptEdits, line),
            Decision::Run,
            "{line}"
        );
        assert_ne!(
            decide(true, PermissionMode::Default, line),
            Decision::Run,
            "{line}"
        );
    }
    for line in [
        "rm ../a",
        "rm /etc/hosts",
        "rm out/hosts",
        "rm -r sub",
        "touch .git/config",
        "touch .bashrc",
        "cp a out",
        "rm .",
    ] {
        assert_ne!(
            decide(true, PermissionMode::AcceptEdits, line),
            Decision::Run,
            "{line}"
        );
    }
}

#[test]
fn the_sessions_own_scratch_folder_is_a_working_folder_and_anothers_is_not() {
    let base = tempfile::tempdir().unwrap();
    let base = base.path().canonicalize().unwrap();
    for folder in ["project", "sessions/mine", "sessions/theirs"] {
        std::fs::create_dir_all(base.join(folder)).unwrap();
        std::fs::write(base.join(folder).join("a"), "x").unwrap();
    }
    std::os::unix::fs::symlink(base.join("sessions/theirs"), base.join("sessions/mine/out"))
        .unwrap();
    let permissions = Permissions::default()
        .with_working_dir(&base.join("project").to_string_lossy(), true)
        .with_accept_edits_commands(true)
        .with_mode(PermissionMode::AcceptEdits);
    let mine = base.join("sessions/mine");
    let decide = |permissions: &Permissions, path: &str| {
        permissions
            .judge(
                Caller::ROOT,
                "run_command",
                &Target::Command(format!("rm {}", base.join(path).display())),
                CallKind::Execute,
                None,
            )
            .decision
    };
    assert_ne!(decide(&permissions, "sessions/mine/a"), Decision::Run);
    let with = permissions.with_scratch_dir(Some(&mine.to_string_lossy()));
    assert_eq!(decide(&with, "sessions/mine/a"), Decision::Run);
    for other in [
        "sessions/theirs/a",
        "sessions/mine/out/a",
        "sessions/mine/../theirs/a",
    ] {
        assert_ne!(decide(&with, other), Decision::Run, "{other}");
    }
}
