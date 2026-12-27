//! MCP servers and hooks run in cap units: a stdio server that allocates past its cap fails its
//! call with the cap's text and is started again on the next call (at most three times), a hook
//! bomb is stopped and reports the failure, and a plugin hook keeps its cleared environment
//! behind the unit. Every probe has a ceiling of its own.
//!
//! Like `commands.rs`, the Linux tests need `IMPERIUM_TEST_CGROUP` and are skipped without it.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use imperium_extensions::hooks::{Hook, HookEvent, Hooks};
use imperium_limits::{Caps, Config, Limits};
use imperium_mcp::{Launch, McpServers, ServerSpec};
use imperium_tools::{CapClass, CapScope, CapSource, LimitNotice, Plan};

const PROBE: &str = env!("CARGO_BIN_EXE_limit_probe");
const MIB: u64 = 1 << 20;

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Source {
    limits: Arc<Limits>,
    notices: Mutex<Vec<LimitNotice>>,
    /// The caps each class gets and the last scope asked about.
    scopes: Mutex<Vec<(CapClass, Option<String>)>>,
}

impl CapSource for Source {
    fn plan(&self, class: CapClass, scope: &CapScope) -> Option<Plan> {
        self.scopes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((class, scope.server.clone()));
        Some(Plan {
            limits: Arc::clone(&self.limits),
            caps: Caps {
                memory_bytes: Some(128 * MIB),
                ..Caps::default()
            },
            warn: false,
            session: None,
        })
    }

    fn notice(&self, notice: LimitNotice) {
        self.notices
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(notice);
    }
}

fn make_limits() -> Option<Limits> {
    #[cfg(target_os = "linux")]
    {
        let parent = std::env::var_os("IMPERIUM_TEST_CGROUP")?;
        let root = imperium_limits::cgroup::prepare_child(std::path::Path::new(&parent), "classes")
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

fn source() -> Option<&'static Arc<Source>> {
    static SOURCE: OnceLock<Option<Arc<Source>>> = OnceLock::new();
    SOURCE
        .get_or_init(|| {
            let source = Arc::new(Source {
                limits: Arc::new(make_limits()?),
                notices: Mutex::default(),
                scopes: Mutex::default(),
            });
            imperium_tools::install_cap_source(Arc::clone(&source) as Arc<dyn CapSource>);
            Some(source)
        })
        .as_ref()
}

fn notices(source: &Source) -> Vec<LimitNotice> {
    source
        .notices
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|notice| notice.action != "near_limit")
        .cloned()
        .collect()
}

fn bomb_spec() -> ServerSpec {
    ServerSpec {
        cap_class: None,
        caps: Default::default(),
        read_only: Vec::new(),
        name: "bomb".into(),
        launch: Launch::Stdio {
            command: PROBE.into(),
            args: ["mcp-alloc", "32", "1024"].map(String::from).to_vec(),
            env: Vec::new(),
            cwd: None,
        },
        allow: vec!["*".into()],
        timeout: Duration::from_secs(60),
        sampling: false,
    }
}

#[tokio::test]
async fn an_mcp_server_past_its_cap_fails_its_call_and_is_restarted_at_most_three_times() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    // The notices are the process's, kept across tests: only this test's are counted.
    let before = notices(source).len();
    let (servers, failed) = McpServers::connect(vec![bomb_spec()]).await;
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(
        servers.runtime_status("bomb"),
        Some(imperium_mcp::RuntimeStatus::Connected)
    );
    assert!(
        source
            .scopes
            .lock()
            .unwrap()
            .contains(&(CapClass::Mcp, Some("bomb".into()))),
        "the plan was asked for the server by name"
    );
    // The first stop, then three restarts that are stopped in turn.
    for round in 0..4 {
        let error = servers
            .call("mcp__bomb__bomb", "{}", None)
            .await
            .expect_err("the server allocates past its cap");
        assert!(
            error.starts_with("memory limit 128 MiB reached"),
            "round {round}: {error}"
        );
        assert!(
            error.contains("the server and everything it started"),
            "{error}"
        );
        assert!(error.contains("limits.mcp.memory_mb"), "{error}");
        assert_eq!(
            servers
                .runtime_status("bomb")
                .and_then(imperium_mcp::RuntimeStatus::error),
            Some("failed: memory limit")
        );
    }
    // A fourth restart inside the window is not made.
    let error = servers
        .call("mcp__bomb__bomb", "{}", None)
        .await
        .expect_err("a server stopped three times stays failed");
    assert!(error.contains("stays failed"), "{error}");
    // And the next call is refused as well, not started again.
    let again = servers
        .call("mcp__bomb__bomb", "{}", None)
        .await
        .expect_err("a server given up on stays failed");
    assert!(again.contains("stays failed"), "{again}");
    let stops: Vec<_> = notices(source)
        .into_iter()
        .skip(before)
        .filter(|n| n.class == "mcp" && n.action == "stopped")
        .collect();
    assert_eq!(stops.len(), 4, "{stops:?}");
    assert_eq!(stops[0].setting, "limits.mcp.memory_mb");
}

#[tokio::test]
async fn an_mcp_server_a_cap_stops_while_starting_fails_with_the_limit_reason() {
    let _serial = SERIAL.lock().await;
    let Some(_source) = source() else { return };
    let mut spec = bomb_spec();
    if let Launch::Stdio { args, .. } = &mut spec.launch {
        args.push("--on-initialize".into());
    }
    let (servers, failed) = McpServers::connect(vec![spec]).await;
    assert_eq!(servers.tools().count(), 0);
    assert_eq!(
        servers
            .runtime_status("bomb")
            .and_then(imperium_mcp::RuntimeStatus::error),
        Some("failed: memory limit")
    );
    let [failure] = failed.as_slice() else {
        panic!("one server failed to start: {failed:?}");
    };
    assert!(
        failure.reason.starts_with("failed: memory limit"),
        "{failure:?}"
    );
    assert!(
        failure.reason.contains("limits.mcp.memory_mb"),
        "{failure:?}"
    );
}

#[tokio::test]
async fn a_hook_bomb_is_stopped_and_the_hook_fails_without_blocking() {
    let _serial = SERIAL.lock().await;
    let Some(source) = source() else { return };
    let before = notices(source).len();
    let hook = Hook {
        event: HookEvent::ToolBefore,
        matcher: "*".into(),
        command: PROBE.into(),
        args: Some(
            ["alloc", "32", "1024", "--pause-ms", "50"]
                .map(String::from)
                .to_vec(),
        ),
        http: None,
        timeout: Duration::from_secs(60),
        cwd: None,
        origin: "test".into(),
        may_rewrite: false,
        plugin_env_root: None,
    };
    let dir = tempfile::tempdir().unwrap();
    let verdict = Hooks::new(vec![hook])
        .run(
            HookEvent::ToolBefore,
            Some("run_command"),
            &serde_json::json!({}),
            dir.path(),
        )
        .await;
    assert_eq!(verdict, imperium_extensions::hooks::Verdict::Allow);
    let after = notices(source);
    let stop = after[before..]
        .iter()
        .find(|n| n.class == "hook")
        .expect("the hook's stop is reported");
    assert_eq!(stop.action, "stopped");
    assert_eq!(stop.limit, "memory");
    assert_eq!(stop.setting, "limits.hooks.memory_mb");
}

/// A plugin's hook starts with a cleared environment, and a unit does not hand it the daemon's.
#[tokio::test]
async fn a_plugin_hook_keeps_its_cleared_environment_in_a_unit() {
    let _serial = SERIAL.lock().await;
    let Some(_source) = source() else { return };
    // Cargo sets this in the test process's environment: the daemon's own, not the plugin's.
    assert!(std::env::var_os("CARGO_MANIFEST_DIR").is_some());
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("env.txt");
    let script = if cfg!(windows) {
        format!("set > \"{}\"", out.display())
    } else {
        format!("env > '{}'", out.display())
    };
    let hook = Hook {
        event: HookEvent::ToolBefore,
        matcher: "*".into(),
        command: script,
        args: None,
        http: None,
        timeout: Duration::from_secs(30),
        cwd: None,
        origin: "plugin".into(),
        may_rewrite: false,
        plugin_env_root: Some(dir.path().to_path_buf()),
    };
    Hooks::new(vec![hook])
        .run(
            HookEvent::ToolBefore,
            Some("run_command"),
            &serde_json::json!({}),
            dir.path(),
        )
        .await;
    let text = std::fs::read_to_string(&out).expect("the hook ran");
    assert!(!text.contains("CARGO_MANIFEST_DIR"), "{text}");
    assert!(text.contains("CLAUDE_PLUGIN_ROOT"), "{text}");
}
