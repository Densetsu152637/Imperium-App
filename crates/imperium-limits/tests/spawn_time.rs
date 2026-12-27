//! What a cap unit adds to starting a process: each start is timed from the spawn to the exit,
//! without a unit and in one, and a command hook (one per tool call) the same way, reported
//! separately. Ignored: the numbers are for reading, not a bound, so nothing here fails on a slow
//! machine. CI's `limits` job runs it on each OS and prints the `MEASURE` lines:
//!
//! `cargo test -p imperium-limits --test spawn_time -- --ignored --nocapture`
//!
//! On Linux it needs a delegated subtree in `IMPERIUM_TEST_CGROUP` (`scripts/ci/limits-cgroup.sh`)
//! and is skipped without one.

use std::{
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use imperium_extensions::hooks::{Hook, HookEvent, Hooks};
use imperium_limits::{Caps, Class, Config, Ending, Limits, UnitSpec};
use imperium_tools::{CapClass, CapScope, CapSource, LimitNotice, Plan};

const PROBE: &str = env!("CARGO_BIN_EXE_limit_probe");
const ROUNDS: usize = 40;

/// Caps high enough that neither probe nor shell ever reaches them.
fn roomy() -> Caps {
    Caps {
        memory_bytes: Some(1 << 30),
        ..Caps::default()
    }
}

struct Source(Arc<Limits>);

impl CapSource for Source {
    fn plan(&self, _class: CapClass, _scope: &CapScope) -> Option<Plan> {
        Some(Plan {
            limits: Arc::clone(&self.0),
            caps: roomy(),
            warn: false,
            session: None,
        })
    }

    fn notice(&self, _notice: LimitNotice) {}
}

fn make_limits() -> Option<Limits> {
    #[cfg(target_os = "linux")]
    {
        let parent = std::env::var_os("IMPERIUM_TEST_CGROUP")?;
        let root = imperium_limits::cgroup::prepare_child(std::path::Path::new(&parent), "timing")
            .expect("the test's cgroup root");
        Some(
            Limits::new(Config {
                cgroup_root: Some(root),
                launcher: Some(imperium_limits::Launcher {
                    program: PROBE.into(),
                    args: vec!["launch".into()],
                }),
                ..Config::default()
            })
            .expect("limits on the delegated subtree"),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(Limits::new(Config::default()).expect("limits"))
    }
}

/// Median and 95th percentile, in milliseconds.
fn summary(mut times: Vec<Duration>) -> (f64, f64) {
    times.sort();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100].as_secs_f64() * 1000.0;
    (at(50), at(95))
}

fn report(what: &str, mechanism: &str, times: Vec<Duration>) {
    let (median, p95) = summary(times);
    println!(
        "MEASURE spawn_time os={} mechanism={mechanism} what={what} rounds={ROUNDS} \
         median_ms={median:.2} p95_ms={p95:.2}",
        std::env::consts::OS
    );
}

async fn plain_start() -> Duration {
    let start = Instant::now();
    let status = tokio::process::Command::new(PROBE)
        .args(["sleep", "0"])
        .stdout(Stdio::null())
        .status()
        .await
        .expect("the probe starts");
    assert!(status.success(), "{status}");
    start.elapsed()
}

async fn unit_start(limits: &Limits) -> Duration {
    let start = Instant::now();
    let spec = UnitSpec {
        class: Class::Command,
        caps: roomy(),
        session: None,
        label: "timing".to_owned(),
    };
    let mut command = limits.command(spec, PROBE).expect("the unit");
    command.args(["sleep", "0"]).stdout(Stdio::null());
    let mut unit = command.spawn().expect("the probe starts in its unit");
    let ending = unit.ended().await;
    assert!(
        matches!(ending, Ending::Exited(status) if status.success()),
        "{ending:?}"
    );
    start.elapsed()
}

async fn hook_times() -> Vec<Duration> {
    let hooks = Hooks::new(vec![Hook {
        event: HookEvent::ToolBefore,
        matcher: "*".into(),
        command: "exit 0".into(),
        args: None,
        http: None,
        timeout: Duration::from_secs(60),
        cwd: None,
        origin: "test".into(),
        may_rewrite: false,
        plugin_env_root: None,
    }]);
    let dir = tempfile::tempdir().unwrap();
    let input = serde_json::json!({});
    let mut times = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let start = Instant::now();
        hooks
            .run(
                HookEvent::ToolBefore,
                Some("run_command"),
                &input,
                dir.path(),
            )
            .await;
        times.push(start.elapsed());
    }
    times
}

/// One test: the cap source is installed once per process, so the runs without a unit come first.
#[tokio::test]
#[ignore = "a measurement; CI's limits job runs it with --ignored"]
async fn spawn_time_with_and_without_a_unit() {
    let Some(limits) = make_limits() else {
        eprintln!("skipped: needs IMPERIUM_TEST_CGROUP");
        return;
    };
    let limits = Arc::new(limits);
    let mechanism = format!("{:?}", limits.mechanism()).replace(' ', "");

    let mut plain = Vec::with_capacity(ROUNDS);
    let mut capped = Vec::with_capacity(ROUNDS);
    // Alternated, so a load change on the runner falls on both.
    for _ in 0..ROUNDS {
        plain.push(plain_start().await);
        capped.push(unit_start(&limits).await);
    }
    report("process_plain", &mechanism, plain);
    report("process_unit", &mechanism, capped);

    report("hook_plain", &mechanism, hook_times().await);
    imperium_tools::install_cap_source(Arc::new(Source(limits)));
    report("hook_unit", &mechanism, hook_times().await);
}
