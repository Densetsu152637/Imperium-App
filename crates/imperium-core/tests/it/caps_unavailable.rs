//! A daemon that could not set up its cap units. A process of its own: the daemon's caps are
//! installed once per process.

use std::process::Stdio;
use std::time::Duration;

use imperium_config::{LimitsStatus, Paths, limits_status_file};
use imperium_core::limits::{LimitsState, install};
use imperium_limits::{Mechanism, delegation::Outcome};
use imperium_tools::{CapClass, CapScope, RunSpec, SpawnIo, start_supervised};

use crate::own_process::in_own_process;

/// Starts a short program as `class` and says why when it was refused.
async fn start(class: CapClass) -> Result<(), String> {
    let mut command = tokio::process::Command::new(if cfg!(windows) { "cmd" } else { "sh" });
    command.args(if cfg!(windows) {
        ["/c", "exit 0"]
    } else {
        ["-c", "exit 0"]
    });
    let scope = CapScope::default();
    let run = RunSpec::new(class, "the program", &scope, None);
    let io = SpawnIo::new(Stdio::null(), Stdio::null(), Stdio::null());
    let started = start_supervised(command, run, io).map_err(|error| error.to_string())?;
    tokio::time::timeout(Duration::from_secs(20), started.process.completion())
        .await
        .expect("it ends");
    Ok(())
}

fn status(paths: &Paths) -> LimitsStatus {
    let file = limits_status_file(paths.data_dir());
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

#[tokio::test]
async fn enforce_refuses_mcp_servers_and_the_browser_and_status_says_so() {
    if !in_own_process(
        "caps_unavailable::enforce_refuses_mcp_servers_and_the_browser_and_status_says_so",
    ) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    let config = paths.user_config_file();
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, "[limits]\nmode = \"enforce\"\n").unwrap();
    let outcome = Outcome {
        mechanism: Mechanism::RlimitPoll,
        root: None,
        via: None,
        reasons: Vec::new(),
    };
    let state = LimitsState::start_without_units(&paths, outcome).expect("the daemon's caps");
    install(state.clone());

    for class in [CapClass::Mcp, CapClass::Browser] {
        let error = start(class).await.expect_err("it would run uncapped");
        assert!(error.contains("limits.mode is \"enforce\""), "{error}");
        assert!(error.contains("imperium limits status"), "{error}");
        assert!(error.contains("Restart Imperium"), "{error}");
    }
    for class in [CapClass::Command, CapClass::Hook, CapClass::Internal] {
        start(class).await.expect("it runs without caps");
    }
    let report = status(&paths).render(true);
    assert!(report.contains("could not be set up"), "{report}");
    assert!(
        report.contains("stdio MCP servers and the browser are refused"),
        "{report}"
    );

    // Every other mode keeps the uncapped fallback, and the status names what runs uncapped.
    for mode in ["warn", "off"] {
        std::fs::write(&config, format!("[limits]\nmode = \"{mode}\"\n")).unwrap();
        state.refresh("test");
        for class in [CapClass::Mcp, CapClass::Browser] {
            start(class).await.expect("it runs without caps");
        }
        let report = status(&paths).render(true);
        assert!(
            report.contains("stdio MCP servers and the browser run without caps"),
            "{report}"
        );
    }
}
