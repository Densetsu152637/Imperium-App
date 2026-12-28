//! The maths tool over a real environment inside the real confinement. It runs only with
//! `IMPERIUM_REQUIRE_CAS=1` (it downloads the environment, or uses the one in
//! `IMPERIUM_CAS_DATA`), and then nothing in it skips: a missing protection fails it.

use imperium_api::{ToolContext, ToolProvider};
use imperium_local::cas_env::{self, Pins, Ready, Status};
use imperium_local::searxng_env::{HttpFetch, SystemRunner};
use imperium_tools::CasTool;
use imperium_tools::confine::{self, Profile};
use std::path::{Path, PathBuf};

async fn environment(data: PathBuf) -> Ready {
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let pins = Pins::current().expect("uv publishes a build for this machine");
        let fetch = HttpFetch::new(handle).unwrap();
        let runner = SystemRunner {
            timeout: cas_env::TIMEOUT,
        };
        let tools = cas_env::Tools {
            fetch: &fetch,
            runner: &runner,
            vars: std::env::vars().collect(),
            grant: &cas_env::grant,
        };
        cas_env::setup(&data, &pins, &tools, &mut |line| eprintln!("{line}")).unwrap();
        match cas_env::status(&data, &pins) {
            Status::Ready(ready) => ready,
            other => panic!("not ready: {other:?}"),
        }
    })
    .await
    .unwrap()
}

fn tool(ready: &Ready, temp: &Path) -> CasTool {
    CasTool::new(&ready.dir, &ready.python, temp, Some("test".into()))
        .with_launcher(env!("CARGO_BIN_EXE_imperium-core"))
}

async fn call(tool: &CasTool, arguments: &str) -> Result<String, String> {
    let context = ToolContext {
        root: Path::new("."),
        emit: &|_| {},
        sampler: None,
    };
    tool.call(&context, "cas", arguments).await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_equation_is_solved_inside_the_confinement_and_limits_end_one_call_only() {
    if std::env::var_os("IMPERIUM_REQUIRE_CAS").is_none() {
        eprintln!("skipped: set IMPERIUM_REQUIRE_CAS=1");
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let data = std::env::var_os("IMPERIUM_CAS_DATA")
        .map_or_else(|| scratch.path().join("data"), PathBuf::from);
    let ready = environment(data).await;
    let tool = tool(&ready, &scratch.path().join("temp"));
    assert_eq!(tool.start().await, Vec::<String>::new());
    assert_eq!(tool.specs().len(), 1);

    let solve = r#"{"function":"solve","args":{"equations":["x^2 = 4"]}}"#;
    let (first, second) = tokio::join!(call(&tool, solve), call(&tool, solve));
    for answer in [first.unwrap(), second.unwrap()] {
        assert!(answer.contains("-2") && answer.contains('2'), "{answer}");
    }
    // A symbolic 14 by 14 determinant is refused by the guard before SymPy starts.
    let rows: Vec<String> = (0..14)
        .map(|row| {
            let cells: Vec<String> = (0..14).map(|column| format!("a{row}x{column}")).collect();
            format!("[{}]", cells.join(","))
        })
        .collect();
    let huge = serde_json::json!({"function": "matrix", "args":
        {"matrix": format!("[{}]", rows.join(",")), "operation": "det"}});
    let refused = result(&tool, &huge.to_string()).await;
    assert_eq!(refused["category"], "math", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("at most 8 rows and columns"), "{refused}");

    // The guard passes an integer of up to 100 digits, but SymPy cannot factor this product of
    // two 40 digit primes: the worker runs until its CPU time (15 s) or wall clock (20 s) limit.
    let endless = r#"{"function":"factor","args":{"expression":"12193263113702179522618503273386678861948712085003622923179237463785811263562633"}}"#;
    let ended = result(&tool, endless).await;
    assert_eq!(ended["category"], "limit", "{ended}");
    let limit = ended["limit"].as_str().unwrap();
    assert!(["cpu", "wall clock"].contains(&limit), "{ended}");

    assert!(call(&tool, solve).await.unwrap().contains("-2"));
}

/// The one result of a call with one calculation.
async fn result(tool: &CasTool, arguments: &str) -> serde_json::Value {
    let text = call(tool, arguments).await.unwrap();
    let mut answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    answer["results"][0].take()
}

/// What the probe reads: each line is `name=yes` when the interpreter could do it.
const PROBE: &str = r#"
import os, socket, sys
def can(f):
    try:
        f()
        return "yes"
    except Exception:
        return "no"
print("home=" + can(lambda: open(sys.argv[1], "rb").read()))
print("network=" + can(lambda: socket.create_connection(("127.0.0.1", int(sys.argv[2])), 2)))
print("variable=" + ("yes" if "IMPERIUM_CANARY" in os.environ else "no"))
"#;

#[tokio::test(flavor = "multi_thread")]
async fn the_real_interpreter_has_no_user_files_network_or_variables_inside() {
    if std::env::var_os("IMPERIUM_REQUIRE_CAS").is_none() {
        eprintln!("skipped: set IMPERIUM_REQUIRE_CAS=1");
        return;
    }
    let scratch = tempfile::tempdir().unwrap();
    let data = std::env::var_os("IMPERIUM_CAS_DATA")
        .map_or_else(|| scratch.path().join("data"), PathBuf::from);
    let ready = environment(data).await;
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap();
    let canary = tempfile::NamedTempFile::new_in(home).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let args: Vec<std::ffi::OsString> = vec![
        "-I".into(),
        "-B".into(),
        "-c".into(),
        PROBE.into(),
        canary.path().into(),
        port.into(),
    ];
    let lines = |mut command: std::process::Command| {
        let output = command.env("IMPERIUM_CANARY", "1").output().unwrap();
        String::from_utf8_lossy(&output.stdout).replace('\r', "")
    };
    // The control: unconfined, all three succeed.
    let mut open = std::process::Command::new(&ready.python);
    open.args(&args);
    assert_eq!(lines(open), "home=yes\nnetwork=yes\nvariable=yes\n");

    let temp = scratch.path().join("temp");
    std::fs::create_dir_all(&temp).unwrap();
    let profile = Profile::new(&ready.dir, &temp);
    let python = profile
        .root()
        .join(ready.python.strip_prefix(&ready.dir).unwrap());
    #[cfg(windows)]
    let launch = confine::launch_via(
        Path::new(env!("CARGO_BIN_EXE_imperium-core")),
        &profile,
        &python,
        &args,
    );
    #[cfg(not(windows))]
    let launch = confine::launch(&profile, &python, args);
    assert_eq!(
        lines(launch.unwrap().into_command()),
        "home=no\nnetwork=no\nvariable=no\n"
    );
}
