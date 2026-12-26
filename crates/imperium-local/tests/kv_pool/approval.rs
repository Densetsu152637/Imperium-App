use imperium_api::LocalModels;
use imperium_config::RoutingSettings;
use imperium_engine::{Session, SessionConfig};
use imperium_local::scan::Format;
use imperium_local::supervisor::Runtimes;
use imperium_protocol::session::{PermissionDecision, SessionEvent};
use imperium_tools::Workspace;
use std::sync::Arc;
use std::time::Duration;

use super::helpers::*;

#[tokio::test]
async fn a_session_parked_on_an_approval_holds_no_claim() {
    // Two 6 GiB models on a 10 GiB GPU: one at a time. The window holds the agent's first
    // prompt (about 5.3k tokens), which a turn refuses when it cannot fit.
    let mut small = settings();
    small.context = 16384.into();
    let (supervisor, log) = start_with(
        vec![
            model("emperor", Format::Gguf),
            model("worker", Format::Gguf),
        ],
        small,
        10,
        Runtimes::default(),
    );
    let local: Arc<dyn LocalModels> = supervisor.clone();
    let dir = tempfile::tempdir().unwrap();
    let session = Session::spawn(SessionConfig {
        id: "parked".into(),
        workspace: Workspace::new(dir.path()).unwrap(),
        model: Some(local_model("emperor")),
        catalog: Vec::new(),
        clients: Default::default(),
        routing: RoutingSettings::default(),
        local: Some(local),
        tools: Vec::new(),
        notices: Vec::new(),
        extensions: Default::default(),
        memory: None,
        context: None,
        enforce: imperium_config::Enforce::Warn,
        pre_approved: Vec::new(),
        launcher: None,
        resume: false,
        resume_policy: imperium_engine::default_resume_policy(),
        instructions: None,
        personality: None,
        max_steps: 10,
        loop_guard: Default::default(),
        background: None,
        checkpoints: None,
        budget_gate: None,
        auto_compact: false,
        auto_compact_at: None,
        attended: true,
        attachments: Default::default(),
        auto_permissions: Default::default(),
        harness: imperium_config::HarnessSettings {
            dereference: imperium_config::HarnessMode::Off,
            state: imperium_config::HarnessMode::Off,
            hints: imperium_config::HarnessMode::Off,
            clarify: imperium_config::HarnessMode::Off,
            ..Default::default()
        },
        keep_agent_state: true,
        effort: Default::default(),
        knowledge: Default::default(),
        journal_path: dir.path().join("journal.jsonl"),
    })
    .unwrap();
    let mut events = session.subscribe();
    session.send("write two files".into()).unwrap();

    // First approval: the agent is asleep, so another session's load takes the GPU.
    let request_id = loop {
        if let SessionEvent::PermissionRequested { request_id, .. } = next_event(&mut events).await
        {
            break request_id;
        }
    };
    let lease = tokio::time::timeout(
        Duration::from_secs(5),
        supervisor.acquire("worker", "other/root"),
    )
    .await
    .expect("a session parked on an approval does not hold the GPU")
    .unwrap();
    assert_eq!(log.stopped(), ["emperor"]);
    drop(lease);
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();

    // Second approval: the turn reloaded its model; asleep again, it is unloaded when idle.
    let request_id = loop {
        if let SessionEvent::PermissionRequested { request_id, .. } = next_event(&mut events).await
        {
            break request_id;
        }
    };
    assert!(
        supervisor.loaded().iter().any(|m| m.model_id == "emperor"),
        "the answered approval reloaded the model"
    );
    supervisor.unload_idle_now(Duration::ZERO).await;
    assert!(supervisor.loaded().is_empty());
    session
        .respond(request_id, PermissionDecision::Allow)
        .unwrap();
    loop {
        match next_event(&mut events).await {
            SessionEvent::TurnCompleted { .. } => break,
            SessionEvent::TurnFailed { message, .. } => panic!("the turn failed: {message}"),
            _ => {}
        }
    }
    assert_eq!(log.launches("emperor"), 3, "reloaded after each park");
}
