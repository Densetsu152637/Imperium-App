//! The default isolation tier (docs/05-tools-and-isolation.md#isolation-tiers): with
//! `isolation.tier` unset the daemon probes the OS tier and uses `os` where it runs, `policy`
//! with a visible notice where it does not; a tier the user set is kept with no probe and no
//! notice, and a repository file can ask only for a stricter tier.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use imperium_core::{Connection, DaemonState};
use imperium_protocol::jsonrpc::{Outcome, Response};
use imperium_protocol::session::SessionEvent;
use serde_json::{Value, json};

/// Nothing listens here; no model call is made.
const NO_MODEL: &str = "http://127.0.0.1:9/v1";

/// A daemon on a fresh configuration plus `extra`, the way `config.toml` would set it.
fn daemon(home: &Path, extra: &str) -> Arc<DaemonState> {
    let config = format!(
        "[models]\ndefault = \"a:m\"\n[endpoints.a]\nbase_url = \"{NO_MODEL}\"\n\
         [workflow]\nenabled = false\n[memory]\nenabled = false\n{extra}"
    );
    let settings = crate::common::config::settings(config);
    DaemonState::new(imperium_config::Paths::under(home), settings, None)
}

fn call(connection: &mut Connection, method: &str, params: Value) -> Value {
    let handled = crate::common::rpc::request(connection, 2, method, params);
    let Some(Response { outcome, .. }) = handled.response else {
        panic!("no immediate reply to {method}");
    };
    match outcome {
        Outcome::Result(value) => value,
        Outcome::Error(error) => panic!("{method}: {error:?}"),
    }
}

fn connect(state: &Arc<DaemonState>) -> Connection {
    imperium_core::treat_every_caller_as_the_user_for_tests(true);
    let mut connection = Connection::new(Arc::clone(state));
    call(
        &mut connection,
        "system.handshake",
        json!({"client": {"name": "test", "version": "0"}, "protocol": {"major": 0, "minor": 121}}),
    );
    connection
}

/// The notices about the OS sandbox the session's transcript holds once it has started.
async fn sandbox_notices(state: &DaemonState, session_id: &str, expect: usize) -> Vec<String> {
    let session = state.session(session_id).unwrap();
    let notices = || {
        session
            .subscribe_with_history()
            .0
            .into_iter()
            .filter_map(|event| match event.event {
                SessionEvent::Notice { message } if message.contains("OS sandbox") => Some(message),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    // Waits for the expected notices, then a little longer, so a second one would be seen.
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        while notices().len() < expect {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    notices()
}

/// Creates a session through `session.create` in `project` and returns its result.
fn create(connection: &mut Connection, project: &Path) -> Value {
    call(
        connection,
        "session.create",
        json!({"project_dir": project.display().to_string()}),
    )
}

/// The session list's entry for `id`.
fn listed(connection: &mut Connection, id: &str) -> Value {
    let list = call(connection, "session.list", json!({}));
    list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|session| session["session_id"] == id)
        .cloned()
        .unwrap()
}

/// Whether a skipped check is a failure (CI sets `IMPERIUM_REQUIRE_OS_SANDBOX`).
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn required() -> bool {
    std::env::var("IMPERIUM_REQUIRE_OS_SANDBOX")
        .is_ok_and(|value| !matches!(value.as_str(), "" | "0"))
}

/// Linux and macOS: a fresh configuration resolves to `os`, `session.create` reports it, and
/// no notice is shown.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn a_fresh_configuration_resolves_to_the_os_tier() {
    if let Err(reason) = imperium_tools::probe_os_tier() {
        assert!(!required(), "the OS sandbox is required here: {reason}");
        eprintln!("skipping: the OS sandbox cannot run here ({reason})");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state.resolve_isolation_default(imperium_tools::probe_os_tier);
    assert_eq!(state.settings().isolation.tier, "os");
    assert_eq!(state.isolation_fallback(), None);
    let mut connection = connect(&state);
    let created = create(&mut connection, project.path());
    let isolation = created["isolation"].as_str().unwrap();
    assert!(isolation.starts_with("tier 1 · OS sandbox"), "{created}");
    assert!(created.get("isolation_notice").is_none(), "{created}");
    let id = created["session_id"].as_str().unwrap();
    assert!(
        listed(&mut connection, id)
            .get("isolation_notice")
            .is_none()
    );
    assert!(sandbox_notices(&state, id, 0).await.is_empty());
}

/// Linux: with bubblewrap not installed (the probe given no program) the default resolves to `policy`, and the notice
/// event names `bubblewrap missing`.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn without_bubblewrap_the_default_is_policy_with_a_notice() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state.resolve_isolation_default(|| imperium_tools::probe_os_tier_at(None));
    assert_eq!(state.settings().isolation.tier, "policy");
    assert_eq!(
        state.isolation_fallback(),
        Some(imperium_tools::OsTierUnavailable::BubblewrapMissing)
    );
    let mut connection = connect(&state);
    let created = create(&mut connection, project.path());
    assert!(created["isolation"].as_str().unwrap().starts_with("tier 0"));
    let id = created["session_id"].as_str().unwrap();
    let notices = sandbox_notices(&state, id, 1).await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("bubblewrap missing"), "{notices:?}");
    assert_eq!(created["isolation_notice"], notices[0].as_str());
}

/// Windows: a fresh configuration resolves to `policy`; the header notice is in the session's
/// summary and the transcript notice is sent once per session.
#[cfg(windows)]
#[tokio::test]
async fn on_windows_a_fresh_configuration_runs_in_policy_with_one_notice() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state.resolve_isolation_default(imperium_tools::probe_os_tier);
    assert_eq!(state.settings().isolation.tier, "policy");
    assert_eq!(
        state.isolation_fallback(),
        Some(imperium_tools::OsTierUnavailable::Windows)
    );
    let mut connection = connect(&state);
    let expected =
        "Commands run with your own rights: the OS sandbox is not available here (Windows)";
    for _ in 0..2 {
        let created = create(&mut connection, project.path());
        assert!(created["isolation"].as_str().unwrap().starts_with("tier 0"));
        assert_eq!(created["isolation_notice"], expected, "{created}");
        let id = created["session_id"].as_str().unwrap();
        assert_eq!(listed(&mut connection, id)["isolation_notice"], expected);
        // Once in each session's transcript.
        assert_eq!(sandbox_notices(&state, id, 1).await, vec![expected]);
    }
}

/// Every OS: with the Landlock backend chosen and the tier unset, Landlock is probed rather than
/// bubblewrap; where it does not work the default is `policy` with the reason in the notice.
#[tokio::test]
async fn the_landlock_backend_is_probed_in_place_of_bubblewrap() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[isolation]\nos_backend = \"landlock\"");
    state.resolve_isolation_default(|| panic!("bubblewrap is not probed for the Landlock backend"));
    let mut connection = connect(&state);
    let created = create(&mut connection, project.path());
    let isolation = created["isolation"].as_str().unwrap();
    match state.isolation_fallback() {
        None => {
            assert_eq!(std::env::consts::OS, "linux", "Landlock needs Linux");
            assert_eq!(state.settings().isolation.tier, "os");
            assert!(isolation.contains("Landlock"), "{created}");
        }
        Some(reason) => {
            assert!(
                matches!(
                    reason,
                    imperium_tools::OsTierUnavailable::LandlockUnavailable(_)
                ),
                "{reason:?}"
            );
            assert_eq!(state.settings().isolation.tier, "policy");
            assert!(isolation.starts_with("tier 0"), "{created}");
            assert_eq!(created["isolation_notice"], reason.notice());
        }
    }
}

/// Every OS: `isolation.tier = "policy"` set by the user is kept, nothing is probed, and no
/// notice is shown.
#[tokio::test]
async fn a_tier_the_user_set_is_kept_with_no_probe_and_no_notice() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "[isolation]\ntier = \"policy\"");
    state.resolve_isolation_default(|| panic!("a tier the user set is not probed"));
    assert_eq!(state.settings().isolation.tier, "policy");
    assert_eq!(state.isolation_fallback(), None);
    let mut connection = connect(&state);
    let created = create(&mut connection, project.path());
    assert!(created["isolation"].as_str().unwrap().starts_with("tier 0"));
    assert!(created.get("isolation_notice").is_none(), "{created}");
    let id = created["session_id"].as_str().unwrap();
    assert!(
        listed(&mut connection, id)
            .get("isolation_notice")
            .is_none()
    );
    assert!(sandbox_notices(&state, id, 0).await.is_empty());
}

/// Every OS: with the tier set by no layer, Settings shows the tier the daemon resolved, as its
/// value and as its default, not the built-in `policy` placeholder.
#[tokio::test]
async fn config_describe_reports_the_resolved_default_tier() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    state.resolve_isolation_default(|| Ok(()));
    let mut connection = connect(&state);
    let described = call(&mut connection, "config.describe", json!({}));
    let entry = described["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["key"] == "isolation.tier")
        .unwrap();
    assert_eq!(entry["value"], "os", "{entry}");
    assert_eq!(entry["default"], "os", "{entry}");
    assert_eq!(entry["source"], "default", "{entry}");
}

/// Every OS: on the default tier, a repository file asking for `policy` is ignored (it is not
/// stricter) and one asking for `container` is applied.
#[tokio::test]
async fn a_repository_file_may_ask_only_for_a_stricter_tier() {
    let home = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    // As where the OS sandbox runs: the default is `os`.
    state.resolve_isolation_default(|| Ok(()));
    assert_eq!(state.settings().isolation.tier, "os");
    let mut connection = connect(&state);
    for (asked, expected) in [("policy", "tier 1"), ("container", "tier 2")] {
        let project = tempfile::tempdir().unwrap();
        let file = project.path().join(".imperium").join("config.toml");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("[isolation]\ntier = \"{asked}\"\n")).unwrap();
        let env = call(
            &mut connection,
            "environments.create",
            json!({"name": format!("Repo {asked}"), "folders": [project.path()]}),
        );
        let config = call(
            &mut connection,
            "environments.config",
            json!({"id": env["id"]}),
        );
        let created = call(
            &mut connection,
            "session.create",
            json!({"environment_id": env["id"]}),
        );
        let isolation = created["isolation"].as_str().unwrap();
        assert!(isolation.starts_with(expected), "{asked}: {created}");
        assert!(created.get("isolation_notice").is_none(), "{created}");
        if asked == "policy" {
            assert!(
                config["refused"]
                    .to_string()
                    .contains("isolation.tier = policy is not stricter than your os"),
                "{config}"
            );
        } else {
            assert!(
                config["applied"]
                    .to_string()
                    .contains("isolation.tier = container"),
                "{config}"
            );
        }
    }
}

/// Every OS: a daemon that never resolved the default (settings built for tests, or a
/// configuration loaded elsewhere) keeps the `policy` placeholder with no notice.
#[tokio::test]
async fn an_unresolved_default_stays_policy_without_a_notice() {
    let home = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let state = daemon(home.path(), "");
    assert!(state.settings().isolation.tier_unset);
    assert_eq!(state.settings().isolation.tier, "policy");
    let mut connection = connect(&state);
    let created = create(&mut connection, project.path());
    assert!(created.get("isolation_notice").is_none(), "{created}");
}
