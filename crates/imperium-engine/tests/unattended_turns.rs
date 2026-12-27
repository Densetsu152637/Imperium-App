//! A turn nobody waits for gives way to the machine's load, until the user comes to wait for it.

mod common;

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use imperium_api::{Load, LoadView};
use imperium_engine::{ResolvedModel, Session, SessionConfig, TurnTicket, UnattendedTurns};
use imperium_models::Endpoint;
use imperium_protocol::session::{PauseCause, SendMode, SessionEvent, TurnPriority};
use imperium_tools::Workspace;

#[derive(Debug)]
struct Busy;

impl LoadView for Busy {
    fn level(&self) -> Load {
        Load::Busy
    }
}

struct Host;

impl UnattendedTurns for Host {
    fn load(&self) -> Arc<dyn LoadView> {
        Arc::new(Busy)
    }

    fn admit(
        &self,
        _model: String,
        _slots: u32,
    ) -> Pin<Box<dyn std::future::Future<Output = TurnTicket> + Send>> {
        Box::pin(async { Box::new(()) as TurnTicket })
    }
}

#[tokio::test]
async fn a_user_message_raises_a_paused_unattended_turn() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing answers at the endpoint: the turn waits before its first call.
    let session = Session::spawn(SessionConfig {
        model: Some(ResolvedModel {
            spec: "llamacpp:q".into(),
            endpoint: Endpoint {
                base_url: "http://127.0.0.1:1/v1".into(),
                api_key: None,
            },
            model: "q".into(),
            pricing: None,
            local: true,
            context_window: None,
            kind: "llamacpp".into(),
            reasoning: None,
        }),
        ..common::session_config(
            "unattended-1".into(),
            Workspace::new(dir.path()).unwrap(),
            dir.path().join(".journal.jsonl"),
        )
    })
    .unwrap();
    session.set_unattended_turns(Arc::new(Host));
    let mut events = session.subscribe();
    session.send_unattended("review the notes".into()).unwrap();

    let paused = async {
        loop {
            let event = events.recv().await.unwrap();
            if let SessionEvent::Paused { cause, .. } = event.event {
                break cause;
            }
        }
    };
    let cause = tokio::time::timeout(Duration::from_secs(10), paused)
        .await
        .expect("the unattended turn gives way");
    assert_eq!(cause, PauseCause::Load);
    assert_eq!(session.turn_priority(), TurnPriority::Unattended);

    session
        .send_message("are you there?".into(), SendMode::Queue, None)
        .unwrap();
    let resumed =
        async { while !matches!(events.recv().await.unwrap().event, SessionEvent::Resumed {}) {} };
    tokio::time::timeout(Duration::from_secs(10), resumed)
        .await
        .expect("the user's message ends the wait");
    assert_eq!(session.turn_priority(), TurnPriority::User);
}
