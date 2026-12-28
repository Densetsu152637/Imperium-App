//! The approved `cursus-server` runs through the handle it was hashed through. A Linux cap unit execs
//! its launcher first, which closes that close-on-exec handle, so the path to execute must still
//! name the file afterwards. Its own `main` plays the launcher, as the daemon's `limit` does.

#[cfg(target_os = "linux")]
fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|arg| arg == "limit") {
        std::process::exit(imperium_limits::launcher::run(args.collect()));
    }
    a_held_descriptor_program_runs_through_a_unit();
}

#[cfg(not(target_os = "linux"))]
fn main() {}

#[cfg(target_os = "linux")]
fn a_held_descriptor_program_runs_through_a_unit() {
    use imperium_limits::{Caps, Class, Config, Ending, Launcher, Limits, UnitSpec};
    use imperium_local::caller::Verdict;
    use imperium_local::cursus_runtime::{Probe, approve, exe_name, inspect, verify};

    let data = tempfile::tempdir().expect("data");
    let source = tempfile::tempdir().expect("source");
    // A real executable (`true`), approved as the server.
    let server = source.path().join(exe_name());
    let body = std::fs::read("/bin/true").expect("/bin/true");
    std::fs::write(&server, body).expect("copy");
    let candidate = inspect(&server, &[]).expect("inspect");
    approve(
        data.path(),
        &candidate,
        1,
        Verdict::User,
        |_, _| Probe {
            version: Some("cursus-server 0.0.0".into()),
            cuda: Some(false),
        },
        |_| Ok(false),
    )
    .expect("approve");
    let verified = verify(data.path()).expect("verify");

    let limits = Limits::new(Config {
        launcher: Some(Launcher {
            program: std::env::current_exe().expect("test binary"),
            args: vec!["limit".into()],
        }),
        ..Config::default()
    })
    .expect("units");
    let spec = UnitSpec {
        class: Class::Model,
        caps: Caps::default(),
        session: None,
        label: "held".into(),
    };
    let ending = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(async {
            let mut unit = limits
                .command(spec, verified.exec_path())
                .expect("command")
                .spawn()
                .expect("spawn");
            unit.ended().await
        });
    assert!(
        matches!(&ending, Ending::Exited(status) if status.success()),
        "{ending:?}"
    );
    println!("held descriptor through a unit: ok");
}
