//! A process that exited and is not reaped yet uses nothing: it neither stops a capped unit nor
//! keeps an ended tree from being confirmed empty.
#![cfg(unix)]

use std::time::Duration;

use imperium_limits::{Caps, Class, Config, Ending, Limits, UnitSpec};

/// The poll (macOS, and Linux without a cgroup), under a memory and a process cap.
fn polled() -> Limits {
    Limits::new(Config {
        #[cfg(target_os = "linux")]
        launcher: Some(imperium_limits::Launcher {
            program: env!("CARGO_BIN_EXE_limit_probe").into(),
            args: vec!["launch".into()],
        }),
        ..Config::default()
    })
    .expect("limits")
}

#[tokio::test]
async fn an_exited_child_nobody_reaps_does_not_stop_its_capped_unit() {
    let limits = polled();
    let spec = UnitSpec {
        class: Class::Command,
        caps: Caps {
            memory_bytes: Some(1 << 30),
            processes: Some(64),
            ..Caps::default()
        },
        session: None,
        label: "unreaped child".to_owned(),
    };
    // The shell becomes a program that never waits for the child it inherited. The child lives
    // through several polls, then stays a zombie for several more.
    let mut command = limits.command(spec, "sh").expect("the unit");
    command.args(["-c", "sleep 1 & exec sleep 3"]);
    let mut unit = command.spawn().expect("it starts");
    let ended = tokio::time::timeout(Duration::from_secs(20), unit.ended())
        .await
        .expect("it ends");
    assert!(
        matches!(ended, Ending::Exited(status) if status.success()),
        "{ended:?}"
    );
}

/// This process stands in for a PID 1 that never reaps: orphans of the tree come to it and stay
/// zombies, which keep the group id in use.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_tree_that_left_only_zombies_is_confirmed_empty() {
    rustix::process::set_child_subreaper(Some(rustix::process::getpid())).expect("a subreaper");
    let mut shell = tokio::process::Command::new("sh");
    shell.args(["-c", "sleep 30 & exit 0"]);
    let mut unit = imperium_limits::Unit::start_browser_tree(shell).expect("start the tree");
    let group = rustix::process::Pid::from_raw(i32::try_from(unit.id()).unwrap()).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), unit.ended()).await;
    assert!(matches!(ended, Ok(Ending::Exited(_))), "{ended:?}");
    let exit = unit.tree_exit();
    assert!(!exit.confirmed(), "the helper still runs");
    unit.stop();
    tokio::time::timeout(Duration::from_secs(5), unit.finished())
        .await
        .expect("supervision ends");
    drop(unit);
    assert!(
        rustix::process::test_kill_process_group(group).is_ok(),
        "the zombie keeps the group"
    );
    assert!(exit.confirmed(), "nothing of the tree runs");
}
