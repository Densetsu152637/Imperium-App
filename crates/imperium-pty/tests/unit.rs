//! The terminal's unit (resource-caps stage 7): the shell is adopted into an uncapped `terminal`
//! unit (S2) that ends it, a terminal outside the desktop gate gets `command` caps in place
//! (L13), and on Linux the supervisor ends a stubborn tree with `cgroup.kill` where the unit is
//! a delegated cgroup (L8).

mod common;

use std::sync::Arc;

use common::{spawn_pty, wait_for, work_dir};
use imperium_limits::{Caps, Limits};
use imperium_pty::{Pty, Spec, UnitRequest};

#[cfg(unix)]
const SHELL: &str = "/bin/sh";

#[cfg(windows)]
fn cmd() -> std::path::PathBuf {
    common::system32("cmd.exe")
}

fn make_limits() -> Option<Arc<Limits>> {
    common::make_limits()
}

fn with_unit(mut spec: Spec, limits: &Arc<Limits>) -> Spec {
    spec.limits = Some(UnitRequest {
        limits: Arc::clone(limits),
        session: Some("s1".to_owned()),
        label: "terminal".to_owned(),
    });
    spec
}

#[cfg(unix)]
fn shell_spec(dir: &std::path::Path) -> Spec {
    common::spec(SHELL, &[], dir)
}

#[cfg(windows)]
fn shell_spec(dir: &std::path::Path) -> Spec {
    common::spec(cmd(), &[], dir)
}

#[cfg(unix)]
const NEWLINE: &str = "\n";
#[cfg(windows)]
const NEWLINE: &str = "\r\n";

#[test]
fn a_terminal_runs_in_an_uncapped_unit_that_ends_everything_in_it() {
    let Some(limits) = make_limits() else { return };
    let dir = work_dir();
    let pty = spawn_pty(with_unit(shell_spec(dir.path()), &limits));
    let unit = pty.unit().expect("the terminal has a unit");
    assert!(!unit.is_capped(), "a gated terminal has no caps (S2)");
    assert!(limits.adopted_capped("s1").is_empty());
    #[cfg(unix)]
    {
        // Two lines: to an interactive bash 3.2 (macOS) `!:` is a history reference.
        pty.write(b"sleep 60 & job=$!\necho JOB:$job:END\n")
            .unwrap();
        let job = common::wait_for_number(&pty, "JOB:", ":END");
        assert!(common::alive(job));
        pty.end();
        common::wait_gone("the background job", job);
    }
    #[cfg(windows)]
    {
        pty.write(b"start /b ping -n 63 127.0.0.1 > nul\r\n")
            .unwrap();
        common::wait_until("the ping to start", || !common::ping_pids("63").is_empty());
        pty.end();
        common::wait_until("the ping to end", || common::ping_pids("63").is_empty());
    }
}

#[test]
fn a_terminal_outside_the_gate_gets_command_caps_where_it_is() {
    let Some(limits) = make_limits() else { return };
    let dir = work_dir();
    let pty = spawn_pty(with_unit(shell_spec(dir.path()), &limits));
    assert!(limits.adopted_capped("s1").is_empty());
    let caps = Caps {
        memory_bytes: Some(2 << 30),
        ..Caps::default()
    };
    assert!(pty.set_caps(caps).expect("the caps are set"));
    let unit = pty.unit().expect("a unit");
    assert!(unit.is_capped());
    assert_eq!(limits.adopted_capped("s1").len(), 1);
    // The terminal is the same one: the shell still answers, nothing was moved or restarted.
    #[cfg(unix)]
    let (typed, expected) = ("echo sw-$((6*7))", "sw-42");
    #[cfg(windows)]
    let (typed, expected) = ("echo sw-%OS%", "sw-Windows_NT");
    pty.write(format!("{typed}{NEWLINE}").as_bytes()).unwrap();
    wait_for(&pty, expected);
    pty.end();
}

#[test]
fn a_terminal_without_a_unit_has_none_and_takes_no_caps() {
    let dir = work_dir();
    // Explicitly none: `IMPERIUM_TEST_UNIT=1` would give the spec a unit.
    let mut spec = shell_spec(dir.path());
    spec.limits = None;
    let pty: Arc<Pty> = spawn_pty(spec);
    assert!(pty.unit().is_none());
    assert!(!pty.set_caps(Caps::default()).expect("no unit, no error"));
    pty.end();
}

/// L8: a descendant that ignores `SIGHUP` outlives the supervisor's polite step, and the
/// supervisor ends it with `cgroup.kill` of the unit; the shell's own exit is still reported.
#[cfg(target_os = "linux")]
#[test]
fn the_supervisor_ends_a_stubborn_tree_with_cgroup_kill_in_a_delegated_unit() {
    let Some(limits) = make_limits() else { return };
    let dir = work_dir();
    let trace = dir.path().join("trace.txt");
    let spec = with_unit(
        common::spec_with_flags(
            SHELL,
            &["-c", "trap '' HUP; sleep 60 & echo JOB:$!:END; sleep 60"],
            dir.path(),
            &["--test-trace", trace.to_str().unwrap()],
        ),
        &limits,
    );
    let pty = Pty::spawn(spec).expect("the terminal starts");
    let job = common::wait_for_number(&pty, "JOB:", ":END");
    assert!(common::alive(job));
    pty.end();
    common::wait_gone("the stubborn descendant", job);
    // The supervisor writes the line after the kill, once it has reaped: wait for it.
    common::wait_until("the supervisor to report cgroup.kill", || {
        std::fs::read_to_string(&trace)
            .is_ok_and(|text| text.lines().any(|line| line == "cgroup kill"))
    });
}
